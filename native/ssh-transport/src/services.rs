use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, Weak,
    },
};

use russh::{
    client::{Handle, Msg},
    Channel,
};
use russh_sftp::{
    client::{error::Error as SftpError, Config as SftpConfig, RawSftpSession, SftpSession},
    protocol::{FileAttributes, StatusCode},
};
use tokio::sync::{watch, Mutex, RwLock};

use crate::{
    await_ack, download, drag, files, metrics::Metrics, upload, wait_cancel, DownloadTarget,
    DragSource, Handler, RemoteList, TransferReport, CLOSE_TIMEOUT, SETUP_TIMEOUT,
};

/// File and monitoring channels on the terminal's existing authenticated SSH
/// connection. Each operation can be run independently of terminal input.
#[derive(Clone)]
pub struct SessionServices(Arc<Services>);

struct Services {
    session: OnceLock<Weak<Handle<Handler>>>,
    cancel: watch::Sender<bool>,
    active: RwLock<()>,
    metrics: Mutex<Monitor>,
    monitoring: watch::Sender<Option<bool>>,
    metrics_stopped: AtomicBool,
    directory_opening: Arc<Mutex<()>>,
}

#[derive(Default)]
struct Monitor {
    sampler: Metrics,
    failures: u8,
    sampled: bool,
}

const CLOSED: &str = "세션 연결이 종료되었습니다.";

pub enum RemoteChange {
    Rename(String),
    Delete { directory: bool },
    Permissions(u32),
}

impl SessionServices {
    pub(crate) fn new(cancel: watch::Sender<bool>) -> Self {
        Self(Arc::new(Services {
            session: OnceLock::new(),
            cancel,
            active: RwLock::new(()),
            metrics: Mutex::default(),
            monitoring: watch::channel(None).0,
            metrics_stopped: AtomicBool::new(false),
            directory_opening: Arc::default(),
        }))
    }

    pub(crate) fn attach(&self, session: &Arc<Handle<Handler>>) {
        let _ = self.0.session.set(Arc::downgrade(session));
    }

    pub(crate) async fn end(&self) {
        self.0.cancel.send_replace(true);
        // Give active transfers a bounded chance to close their file handles
        // and remove staging paths before disconnecting the underlying session.
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.0.active.write()).await;
    }

    fn session(&self) -> Result<Arc<Handle<Handler>>, String> {
        if *self.0.cancel.borrow() {
            return Err(CLOSED.into());
        }
        self.0
            .session
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| CLOSED.into())
    }

    async fn channel(&self) -> Result<Channel<Msg>, String> {
        let mut cancel = self.0.cancel.subscribe();
        let session = self.session()?;
        let establish = async {
            let mut channel = session
                .channel_open_session()
                .await
                .map_err(|e| e.to_string())?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| e.to_string())?;
            if !await_ack(&mut channel, &mut self.0.cancel.subscribe()).await {
                return Err("서버에서 SFTP를 열 수 없습니다.".to_string());
            }
            Ok(channel)
        };
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            r = tokio::time::timeout(SETUP_TIMEOUT, establish) =>
                r.map_err(|_| "SFTP 채널 연결 시간이 초과됐습니다.".to_owned())?,
        }
    }

    pub(crate) async fn sftp(&self) -> Result<SftpSession, String> {
        self.sftp_with_config(SftpConfig::default()).await
    }

    pub(crate) async fn download_channel(&self) -> Result<SftpSession, String> {
        self.sftp_with_config(SftpConfig {
            max_concurrent_reads: 64,
            ..SftpConfig::default()
        })
        .await
    }

    async fn sftp_with_config(&self, config: SftpConfig) -> Result<SftpSession, String> {
        let channel = self.channel().await?;
        let mut cancel = self.0.cancel.subscribe();
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            r = SftpSession::new_with_config(channel.into_stream(), config) => r.map_err(|e| e.to_string()),
        }
    }

    pub(crate) async fn raw_sftp(&self) -> Result<RawSftpSession, String> {
        let mut cancel = self.0.cancel.subscribe();
        let s = RawSftpSession::new(self.channel().await?.into_stream());
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            result = s.init() => { result.map_err(|e| e.to_string())?; Ok(s) },
        }
    }

    pub async fn drag_source(&self, src: &str) -> Result<DragSource, String> {
        drag::describe(self.raw_sftp().await?, src, self.0.cancel.subscribe()).await
    }

    pub async fn list(&self, dir: &str) -> Result<RemoteList, String> {
        let _active = self.0.active.read().await;
        let s = self.sftp().await?;
        let mut cancel = self.0.cancel.subscribe();
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            result = files::list(&s, dir) => result,
        }
    }

    pub async fn terminal_directory(&self) -> Option<String> {
        let output = crate::ssh_exec::collect(
            &self.session().ok()?,
            &self.0.directory_opening,
            include_str!("terminal_directory.sh").replace("\r\n", "\n"),
            self.0.cancel.subscribe(),
        )
        .await
        .ok()?;
        let path = output.split_once("\nHARBOR_CWD:")?.1.strip_suffix('\0')?;
        (path.starts_with('/') && path.len() <= 4096 && !path.chars().any(char::is_control))
            .then(|| path.to_owned())
    }

    pub async fn change(&self, path: &str, change: RemoteChange) -> Result<(), String> {
        let name = valid_change_path(path)?;
        let mut cancel = self.0.cancel.subscribe();
        let operation = async {
            let _mutation = self.0.active.write().await;
            let sftp = self.sftp().await?;
            match change {
                RemoteChange::Rename(new) => {
                    if !files::valid_remote_name(&new) || new.chars().any(char::is_control) {
                        return Err("새 이름에 사용할 수 없는 문자가 있습니다.".into());
                    }
                    if new == name {
                        return Ok(());
                    }
                    let target = match path.rsplit_once('/') {
                        Some((parent, _)) => format!("{parent}/{new}"),
                        None => new,
                    };
                    match sftp.symlink_metadata(target.as_str()).await {
                        Ok(_) => return Err("같은 이름의 원격 항목이 이미 존재합니다.".into()),
                        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {}
                        Err(err) => return Err(err.to_string()),
                    }
                    sftp.rename(path, target)
                        .await
                        .map_err(|err| err.to_string())
                }
                RemoteChange::Delete { directory } => remove_tree(&sftp, path, directory).await,
                RemoteChange::Permissions(mode) => {
                    if mode > 0o7777 {
                        return Err("권한 값은 0000에서 7777 사이여야 합니다.".into());
                    }
                    let attrs = sftp
                        .symlink_metadata(path)
                        .await
                        .map_err(|err| err.to_string())?;
                    if !attrs.is_regular() && !attrs.is_dir() {
                        return Err("일반 파일과 폴더의 권한만 변경할 수 있습니다.".into());
                    }
                    sftp.set_metadata(
                        path,
                        FileAttributes {
                            permissions: Some(mode),
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|err| err.to_string())
                }
            }
        };
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            result = operation => result,
        }
    }

    pub async fn delete_entries(&self, entries: &[(String, bool)]) -> Result<String, String> {
        for (path, _) in entries {
            valid_change_path(path)?;
        }
        let mut cancel = self.0.cancel.subscribe();
        let operation = async {
            let _mutation = self.0.active.write().await;
            let sftp = self.sftp().await?;
            let mut deleted = 0;
            let mut failures = Vec::new();
            for (path, directory) in entries {
                match remove_tree(&sftp, path, *directory).await {
                    Ok(()) => deleted += 1,
                    Err(error) => failures.push(format!("{path} · {error}")),
                }
            }
            if failures.is_empty() {
                Ok(format!("삭제 완료 · {deleted}개"))
            } else {
                Ok(format!(
                    "삭제 · {deleted}개 완료, {}개 실패 · {}",
                    failures.len(),
                    failures.join(" · ")
                ))
            }
        };
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            result = operation => result,
        }
    }

    pub async fn upload(
        &self,
        src: &Path,
        destination: &str,
        progress: impl Fn(u64, u64) + Send + Sync,
    ) -> Result<TransferReport, String> {
        let _active = self.0.active.read().await;
        let mut cancel = self.0.cancel.subscribe();
        let s = self.raw_sftp().await?;
        upload::upload(&s, src, destination, &progress, &mut cancel).await
    }

    pub async fn download(
        &self,
        src: &str,
        destination: &Path,
        progress: impl Fn(u64, u64) + Send + Sync,
    ) -> Result<TransferReport, String> {
        self.download_as(src, destination, &DownloadTarget::Original, progress)
            .await
            .map(|(report, _)| report)
    }

    pub async fn download_as(
        &self,
        src: &str,
        destination: &Path,
        target: &DownloadTarget,
        progress: impl Fn(u64, u64) + Send + Sync,
    ) -> Result<(TransferReport, PathBuf), String> {
        let _active = self.0.active.read().await;
        download::download(
            self,
            src,
            destination,
            target,
            &progress,
            &mut self.0.cancel.subscribe(),
        )
        .await
    }

    pub(crate) fn configure_monitoring(&self, enabled: bool) {
        self.0.monitoring.send_if_modified(|value| {
            if value.is_none() {
                *value = Some(enabled);
                true
            } else {
                false
            }
        });
    }

    pub fn set_monitoring(&self, enabled: bool) -> bool {
        self.0.monitoring.send_if_modified(|value| {
            let changed = *value != Some(enabled);
            *value = Some(enabled);
            changed
        })
    }

    pub fn monitoring(&self) -> bool {
        *self.0.monitoring.borrow() != Some(false)
    }

    pub fn can_sample(&self) -> bool {
        self.monitoring() && !self.0.metrics_stopped.load(Ordering::Acquire)
    }

    pub async fn metrics(&self) -> Result<serde_json::Value, String> {
        let mut enabled = self.0.monitoring.subscribe();
        let mut cancel = self.0.cancel.subscribe();
        let mut monitor = tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => return Err(CLOSED.into()),
            guard = self.0.metrics.lock() => guard,
        };
        if !self.can_sample() {
            return Ok(serde_json::json!({"unavailable": true}));
        }
        let session = self.session()?;
        let result = tokio::select! {
            biased;
            _ = enabled.wait_for(|value| *value == Some(false)) => {
                return Ok(serde_json::json!({"disabled": true}));
            }
            result = monitor.sampler.sample(&session, cancel) => result,
        };
        if result
            .as_ref()
            .is_ok_and(|value| value["unavailable"] != true)
        {
            monitor.sampled = true;
        } else if !monitor.sampled {
            monitor.failures += 1;
            if monitor.failures >= 2 {
                self.0.metrics_stopped.store(true, Ordering::Release);
            }
        }
        result
    }
}

fn valid_change_path(path: &str) -> Result<&str, String> {
    let name = path.rsplit('/').next().unwrap_or_default();
    if !files::valid_remote_name(name)
        || path.split('/').any(|part| matches!(part, "." | ".."))
        || path.contains('\0')
    {
        return Err("선택한 원격 경로가 올바르지 않습니다.".into());
    }
    Ok(name)
}

async fn remove_tree(sftp: &SftpSession, path: &str, directory: bool) -> Result<(), String> {
    let root = path;
    let mut pending = vec![(path.to_owned(), false)];
    while let Some((path, children_removed)) = pending.pop() {
        let attrs = sftp
            .symlink_metadata(path.as_str())
            .await
            .map_err(|err| format!("{path}: {err}"))?;
        if path == root && attrs.is_dir() != directory {
            return Err(
                "원격 항목의 종류가 바뀌었습니다. 목록을 갱신한 뒤 다시 선택하세요.".into(),
            );
        }
        if !attrs.is_dir() {
            sftp.remove_file(path.as_str())
                .await
                .map_err(|err| format!("{path}: {err}"))?;
        } else if children_removed {
            sftp.remove_dir(path.as_str())
                .await
                .map_err(|err| format!("{path}: {err}"))?;
        } else {
            let entries = sftp
                .read_dir(path.as_str())
                .await
                .map_err(|err| format!("{path}: {err}"))?;
            pending.push((path.clone(), true));
            for item in entries {
                let name = item.file_name();
                if matches!(name.as_str(), "." | "..") {
                    continue;
                }
                if !files::valid_remote_name(&name) {
                    return Err(format!("{path}: 하위 항목의 경로가 올바르지 않습니다."));
                }
                pending.push((files::remote_join(&path, &name), false));
            }
        }
    }
    Ok(())
}
