use std::{
    path::Path,
    sync::{Arc, OnceLock, Weak},
};

use russh::{
    client::{Handle, Msg},
    Channel,
};
use russh_sftp::client::{RawSftpSession, SftpSession};
use tokio::sync::{watch, Mutex, RwLock};

use crate::{
    await_ack, download, drag, files, metrics::Metrics, upload, wait_cancel, DragSource, Handler,
    RemoteList, TransferReport, CLOSE_TIMEOUT, SETUP_TIMEOUT,
};

/// File and monitoring channels on the terminal's existing authenticated SSH
/// connection. Each operation can be run independently of terminal input.
#[derive(Clone)]
pub struct SessionServices(Arc<Services>);

struct Services {
    session: OnceLock<Weak<Handle<Handler>>>,
    cancel: watch::Sender<bool>,
    active: RwLock<()>,
    metrics: Mutex<Metrics>,
}

const CLOSED: &str = "세션 연결이 종료되었습니다.";

impl SessionServices {
    pub(crate) fn new(cancel: watch::Sender<bool>) -> Self {
        Self(Arc::new(Services {
            session: OnceLock::new(),
            cancel,
            active: RwLock::new(()),
            metrics: Mutex::default(),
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

    async fn sftp(&self) -> Result<SftpSession, String> {
        let channel = self.channel().await?;
        let mut cancel = self.0.cancel.subscribe();
        tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => Err(CLOSED.into()),
            r = SftpSession::new(channel.into_stream()) => r.map_err(|e| e.to_string()),
        }
    }

    async fn raw_sftp(&self) -> Result<RawSftpSession, String> {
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
        let _active = self.0.active.read().await;
        let s = self.sftp().await?;
        download::download(
            &s,
            src,
            destination,
            &progress,
            &mut self.0.cancel.subscribe(),
        )
        .await
    }

    pub async fn metrics(&self) -> Result<serde_json::Value, String> {
        let mut cancel = self.0.cancel.subscribe();
        let session = self.session()?;
        let mut sampler = tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => return Err(CLOSED.into()),
            guard = self.0.metrics.lock() => guard,
        };
        sampler.sample(&session, cancel).await
    }
}
