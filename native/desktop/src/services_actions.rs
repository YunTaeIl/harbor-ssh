use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harbor_ssh_transport::{
    DownloadTarget, RemoteChange, RemoteList, SessionServices, TransferReport, DOWNLOAD_COLLISION,
};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tokio::task::JoinHandle;

enum Internal {
    Listed {
        generation: u64,
        result: Result<RemoteList, String>,
    },
    Metrics {
        generation: u64,
        result: Result<serde_json::Value, String>,
    },
    Changed {
        label: &'static str,
        dir: String,
        result: Result<String, String>,
    },
    Done {
        id: u64,
        upload: bool,
        result: Result<(TransferReport, Option<String>), String>,
    },
}

pub enum Event {
    Listed(Result<RemoteList, String>),
    Metrics(Result<serde_json::Value, String>),
    Changed {
        dir: String,
        line: String,
    },
    Job {
        id: u64,
        line: String,
    },
    Completed {
        id: u64,
        refresh_dir: Option<String>,
        line: String,
        open_local: Option<PathBuf>,
        conflict: Option<DownloadRequest>,
    },
}

pub struct DownloadRequest {
    pub remote: String,
    pub folder: PathBuf,
    pub name: String,
    pub file: bool,
}

struct Job {
    id: u64,
    upload: bool,
    local: PathBuf,
    remote: String,
    destination: PathBuf,
    open_local: Option<PathBuf>,
    download_target: DownloadTarget,
    download_file: bool,
    progress: Arc<Mutex<Option<(u64, u64)>>>,
    last_progress: Option<(u64, u64)>,
    started: Option<Instant>,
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

fn rate(bytes: u64, seconds: f64) -> String {
    format!(
        "{}/s",
        crate::services_tools::size(bytes as f64 / seconds.max(0.001))
    )
}

fn fmt_progress(done: u64, total: u64, started: Option<Instant>) -> String {
    let percent = if total == 0 {
        0
    } else {
        ((done as u128) * 100 / (total as u128)) as u64
    };
    let mut text = format!(
        "{}% · {} / {}",
        percent.min(100),
        crate::services_tools::size(done as f64),
        crate::services_tools::size(total as f64)
    );
    if let Some(seconds) = started
        .map(|at| at.elapsed().as_secs_f64())
        .filter(|seconds| *seconds >= 0.2)
    {
        text.push_str(&format!(" · {}", rate(done, seconds)));
    }
    text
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
    metrics_generation: u64,
    change_abort: Option<JoinHandle<()>>,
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
            metrics_generation: 0,
            change_abort: None,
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
        if self.metrics_inflight || !self.service.can_sample() {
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
        let generation = self.metrics_generation;
        let handle = self.runtime.spawn(async move {
            let result = service.metrics().await;
            let _ = tx.send(Internal::Metrics { generation, result }).await;
        });
        self.metrics_abort = Some(handle);
    }

    pub fn monitoring_label(&self) -> &'static str {
        if !self.service.monitoring() {
            "서버 상태 꺼짐"
        } else if !self.service.can_sample() {
            "서버 상태 조회 불가"
        } else {
            "서버 상태 측정 중"
        }
    }

    pub fn reset_monitoring(&mut self) {
        self.metrics_generation = self.metrics_generation.wrapping_add(1);
        if let Some(handle) = self.metrics_abort.take() {
            handle.abort();
        }
        self.metrics_inflight = false;
        self.metrics_last = None;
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
            open_local: None,
            download_target: DownloadTarget::Original,
            download_file: false,
            progress,
            last_progress: None,
            started: None,
        });
        self.notes.push(Event::Job {
            id,
            line: format!("업로드 · {name} · 대기"),
        });
    }

    pub fn download(&mut self, request: DownloadRequest, target: DownloadTarget) {
        self.queue_download(request.remote, request.folder, None, target, request.file);
    }

    pub fn reserved_download(&self, folder: &Path, name: &str) -> bool {
        let target = folder.join(name).to_string_lossy().to_lowercase();
        self.active.iter().chain(&self.queue).any(|job| {
            !job.upload
                && !matches!(job.download_target, DownloadTarget::AutoNumber(_))
                && job
                    .destination
                    .join(job.download_target.name(&job.name()))
                    .to_string_lossy()
                    .to_lowercase()
                    == target
        })
    }

    pub fn open(&mut self, remote: String, destination: PathBuf, name: &str) {
        let target = destination.join(name);
        self.queue_download(
            remote,
            destination,
            Some(target),
            DownloadTarget::Original,
            true,
        );
    }

    fn queue_download(
        &mut self,
        remote: String,
        destination: PathBuf,
        open_local: Option<PathBuf>,
        target: DownloadTarget,
        file: bool,
    ) {
        let id = self.alloc_id();
        let name = base_name(&remote);
        let progress = Arc::new(Mutex::new(None));
        self.queue.push_back(Job {
            id,
            upload: false,
            local: PathBuf::new(),
            remote,
            destination,
            open_local,
            download_target: target,
            download_file: file,
            progress,
            last_progress: None,
            started: None,
        });
        self.notes.push(Event::Job {
            id,
            line: format!("다운로드 · {name} · 대기"),
        });
    }

    pub fn change(
        &mut self,
        path: String,
        dir: String,
        label: &'static str,
        change: RemoteChange,
    ) -> bool {
        if self.change_abort.is_some() {
            return false;
        }
        let service = self.service.clone();
        let tx = self.tx.clone();
        self.change_abort = Some(self.runtime.spawn(async move {
            let result = service
                .change(&path, change)
                .await
                .map(|()| format!("{label} 완료"));
            let _ = tx.send(Internal::Changed { label, dir, result }).await;
        }));
        true
    }

    pub fn delete(&mut self, entries: Vec<(String, bool)>, dir: String) -> bool {
        if self.change_abort.is_some() {
            return false;
        }
        let service = self.service.clone();
        let tx = self.tx.clone();
        self.change_abort = Some(self.runtime.spawn(async move {
            let result = service.delete_entries(&entries).await;
            let _ = tx
                .send(Internal::Changed {
                    label: "삭제",
                    dir,
                    result,
                })
                .await;
        }));
        true
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    pub fn has_transfers(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty() || self.change_abort.is_some()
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
            Internal::Metrics { generation, result } => {
                if generation == self.metrics_generation {
                    self.metrics_inflight = false;
                    self.metrics_abort = None;
                    events.push(Event::Metrics(result));
                }
            }
            Internal::Changed { label, dir, result } => {
                self.change_abort = None;
                let line = match result {
                    Ok(line) => line,
                    Err(error) => format!("{label} 실패 · {error}"),
                };
                events.push(Event::Changed { dir, line });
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
                        let conflict = (result
                            .as_ref()
                            .is_err_and(|error| error == DOWNLOAD_COLLISION)
                            && !upload
                            && job.open_local.is_none())
                        .then(|| DownloadRequest {
                            name: job.download_target.name(&name).to_owned(),
                            remote: job.remote.clone(),
                            folder: job.destination.clone(),
                            file: job.download_file,
                        });
                        let open_local = if result.is_ok() { job.open_local } else { None };
                        let refresh_dir = (upload && result.is_ok()).then_some(job.remote);
                        let line = match result {
                            Ok((report, saved_name)) => {
                                let summary = summary_line(upload, &name, &report);
                                let summary = if let Some(saved_name) =
                                    saved_name.filter(|saved| saved != &name)
                                {
                                    format!("{summary} → {saved_name}")
                                } else {
                                    summary
                                };
                                match final_progress {
                                    Some((done, total)) => format!(
                                        "{summary} · {} / {} · {}",
                                        crate::services_tools::size(done as f64),
                                        crate::services_tools::size(total as f64),
                                        rate(
                                            done,
                                            job.started
                                                .map_or(0.0, |at| at.elapsed().as_secs_f64())
                                        )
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
                            open_local,
                            conflict,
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
                        fmt_progress(done, total, job.started)
                    ),
                });
            }
        }
    }

    fn start_next(&mut self, events: &mut Vec<Event>) {
        if self.active.is_some() {
            return;
        }
        let mut job = match self.queue.pop_front() {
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
        let target = job.download_target.clone();
        job.started = Some(Instant::now());
        let progress_for_cb = progress.clone();
        let cb = move |done: u64, total: u64| {
            if let Ok(mut guard) = progress_for_cb.lock() {
                *guard = Some((done, total));
            }
        };
        self.runtime.spawn(async move {
            let result = if upload {
                service
                    .upload(&local, &remote, cb)
                    .await
                    .map(|report| (report, None))
            } else {
                service
                    .download_as(&remote, &destination, &target, cb)
                    .await
                    .map(|(report, path)| {
                        (
                            report,
                            path.file_name()
                                .map(|name| name.to_string_lossy().into_owned()),
                        )
                    })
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
        if let Some(handle) = self.change_abort.take() {
            handle.abort();
        }
    }
}
