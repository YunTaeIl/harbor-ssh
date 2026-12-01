use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harbor_ssh_transport::{RemoteList, SessionServices, TransferReport};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tokio::task::JoinHandle;

enum Internal {
    Listed {
        generation: u64,
        result: Result<RemoteList, String>,
    },
    Metrics(Result<serde_json::Value, String>),
    Done {
        id: u64,
        upload: bool,
        result: Result<TransferReport, String>,
    },
}

pub enum Event {
    Listed(Result<RemoteList, String>),
    Metrics(Result<serde_json::Value, String>),
    Job {
        id: u64,
        line: String,
    },
    Completed {
        id: u64,
        refresh_dir: Option<String>,
        line: String,
    },
}

struct Job {
    id: u64,
    upload: bool,
    local: PathBuf,
    remote: String,
    destination: PathBuf,
    progress: Arc<Mutex<Option<(u64, u64)>>>,
    last_progress: Option<(u64, u64)>,
}
impl Job {
    fn name(&self) -> String {
        if self.upload {
            self.local
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| base_name(&self.remote))
        } else {
            base_name(&self.remote)
        }
    }
    fn direction(&self) -> &'static str {
        if self.upload {
            "업로드"
        } else {
            "다운로드"
        }
    }
}

fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => trimmed.to_string(),
    }
}

fn fmt_progress(done: u64, total: u64) -> String {
    let percent = if total == 0 {
        0
    } else {
        ((done as u128) * 100 / (total as u128)) as u64
    };
    format!(
        "진행 중: {}% ({} / {})",
        percent.min(100),
        crate::services_tools::size(done as f64),
        crate::services_tools::size(total as f64)
    )
}

fn summary_line(upload: bool, remote_name: &str, report: &TransferReport) -> String {
    let kind = if upload { "업로드" } else { "다운로드" };
    format!(
        "{} 완료: {} (파일 {}개, 폴더 {}개, 건너뜀 {}개)",
        kind, remote_name, report.files, report.folders, report.skipped
    )
}

fn error_line(upload: bool, remote_name: &str, err: &str) -> String {
    let kind = if upload { "업로드" } else { "다운로드" };
    format!("{} 실패: {} - {}", kind, remote_name, err)
}

pub struct Actions {
    service: SessionServices,
    runtime: Handle,
    tx: Sender<Internal>,
    rx: Receiver<Internal>,
    list_generation: u64,
    list_abort: Option<JoinHandle<()>>,
    metrics_abort: Option<JoinHandle<()>>,
    metrics_inflight: bool,
    metrics_last: Option<Instant>,
    min_metrics_interval: Duration,
    queue: VecDeque<Job>,
    active: Option<Job>,
    next_id: u64,
    notes: Vec<Event>,
}

impl Actions {
    pub fn new(service: SessionServices, runtime: Handle) -> Self {
        let (tx, rx) = mpsc::channel(256);
        Self {
            service,
            runtime,
            tx,
            rx,
            list_generation: 0,
            list_abort: None,
            metrics_abort: None,
            metrics_inflight: false,
            metrics_last: None,
            min_metrics_interval: Duration::from_secs(4),
            queue: VecDeque::new(),
            active: None,
            next_id: 1,
            notes: Vec::new(),
        }
    }

    pub fn list(&mut self, path: String) {
        self.list_generation = self.list_generation.wrapping_add(1);
        let generation = self.list_generation;
        if let Some(handle) = self.list_abort.take() {
            handle.abort();
        }
        let service = self.service.clone();
        let tx = self.tx.clone();
        let handle = self.runtime.spawn(async move {
            let result = service.list(&path).await;
            let _ = tx.send(Internal::Listed { generation, result }).await;
        });
        self.list_abort = Some(handle);
    }

    pub fn metrics(&mut self) {
        if self.metrics_inflight {
            return;
        }
        if let Some(last) = self.metrics_last {
            if last.elapsed() < self.min_metrics_interval {
                return;
            }
        }
        self.metrics_inflight = true;
        self.metrics_last = Some(Instant::now());
        let service = self.service.clone();
        let tx = self.tx.clone();
        let handle = self.runtime.spawn(async move {
            let result = service.metrics().await;
            let _ = tx.send(Internal::Metrics(result)).await;
        });
        self.metrics_abort = Some(handle);
    }

    pub fn upload(&mut self, local: PathBuf, destination: String) {
        let id = self.alloc_id();
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| base_name(&destination));
        let progress = Arc::new(Mutex::new(None));
        self.queue.push_back(Job {
            id,
            upload: true,
            local,
            remote: destination,
            destination: PathBuf::new(),
            progress,
            last_progress: None,
        });
        self.notes.push(Event::Job {
            id,
            line: format!("업로드 · {name} · 대기"),
        });
    }

    pub fn download(&mut self, remote: String, destination: PathBuf) {
        let id = self.alloc_id();
        let name = base_name(&remote);
        let progress = Arc::new(Mutex::new(None));
        self.queue.push_back(Job {
            id,
            upload: false,
            local: PathBuf::new(),
            remote,
            destination,
            progress,
            last_progress: None,
        });
        self.notes.push(Event::Job {
            id,
            line: format!("다운로드 · {name} · 대기"),
        });
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    pub fn has_transfers(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    pub fn session(&self) -> (SessionServices, Handle) {
        (self.service.clone(), self.runtime.clone())
    }

    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = std::mem::take(&mut self.notes);
        self.consume_progress(&mut events);
        while let Ok(msg) = self.rx.try_recv() {
            self.handle_internal(msg, &mut events);
        }
        self.start_next(&mut events);
        events
    }

    fn handle_internal(&mut self, msg: Internal, events: &mut Vec<Event>) {
        match msg {
            Internal::Listed { generation, result } => {
                if generation == self.list_generation {
                    events.push(Event::Listed(result));
                }
            }
            Internal::Metrics(result) => {
                self.metrics_inflight = false;
                self.metrics_abort = None;
                events.push(Event::Metrics(result));
            }
            Internal::Done { id, upload, result } => {
                if self.active.as_ref().is_some_and(|job| job.id == id) {
                    if let Some(job) = self.active.take() {
                        let final_progress = job
                            .progress
                            .lock()
                            .ok()
                            .and_then(|mut guard| guard.take())
                            .or(job.last_progress);
                        let name = job.name();
                        let refresh_dir = (upload && result.is_ok()).then_some(job.remote);
                        let line = match result {
                            Ok(report) => {
                                let summary = summary_line(upload, &name, &report);
                                match final_progress {
                                    Some((done, total)) => format!(
                                        "{summary} · {} / {}",
                                        crate::services_tools::size(done as f64),
                                        crate::services_tools::size(total as f64)
                                    ),
                                    None => summary,
                                }
                            }
                            Err(err) => error_line(upload, &name, &err),
                        };
                        events.push(Event::Completed {
                            id,
                            refresh_dir,
                            line,
                        });
                    }
                }
            }
        }
    }

    fn consume_progress(&mut self, events: &mut Vec<Event>) {
        if let Some(job) = self.active.as_mut() {
            let snapshot = job.progress.lock().ok().and_then(|mut g| g.take());
            if let Some((done, total)) = snapshot {
                job.last_progress = Some((done, total));
                events.push(Event::Job {
                    id: job.id,
                    line: format!(
                        "{} · {} · {}",
                        job.direction(),
                        job.name(),
                        fmt_progress(done, total)
                    ),
                });
            }
        }
    }

    fn start_next(&mut self, events: &mut Vec<Event>) {
        if self.active.is_some() {
            return;
        }
        let job = match self.queue.pop_front() {
            Some(job) => job,
            None => return,
        };
        let id = job.id;
        let upload = job.upload;
        let progress = job.progress.clone();
        let tx = self.tx.clone();
        let service = self.service.clone();
        events.push(Event::Job {
            id,
            line: format!("{} · {} · 전송 중", job.direction(), job.name()),
        });
        let local = job.local.clone();
        let remote = job.remote.clone();
        let destination = job.destination.clone();
        let progress_for_cb = progress.clone();
        let cb = move |done: u64, total: u64| {
            if let Ok(mut guard) = progress_for_cb.lock() {
                *guard = Some((done, total));
            }
        };
        self.runtime.spawn(async move {
            let result = if upload {
                service.upload(&local, &remote, cb).await
            } else {
                service.download(&remote, &destination, cb).await
            };
            let _ = tx.send(Internal::Done { id, upload, result }).await;
        });
        self.active = Some(job);
    }
}

impl Drop for Actions {
    fn drop(&mut self) {
        if let Some(handle) = self.list_abort.take() {
            handle.abort();
        }
        if let Some(handle) = self.metrics_abort.take() {
            handle.abort();
        }
    }
}
