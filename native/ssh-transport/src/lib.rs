//! Interactive SSH terminal transport for saved Harbor profiles.

mod download;
mod drag;
mod files;
mod forward;
pub mod metrics;
mod services;
mod ssh_exec;
mod transfer;
mod upload;

pub use download::{DownloadTarget, DOWNLOAD_COLLISION};
pub use drag::{DragEntry, DragSource};
pub use files::{windows_name as validate_download_name, RemoteEntry, RemoteList, TransferReport};
pub use services::{RemoteChange, SessionServices};

use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use harbor_profile_store::{
    host_key_id, local_forwards, monitors_server, HarborStore, LocalForward,
};
use russh::client::{self, Handle};
use russh::keys::{
    self, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh::{Channel, ChannelMsg};
use tokio::sync::{mpsc, oneshot, watch};
use zeroize::Zeroizing;

const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const KEEPALIVE: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const QUEUE: usize = 64;

pub enum Event {
    Verify {
        endpoint: String,
        fingerprint: String,
        reply: oneshot::Sender<bool>,
    },
    Ready,
    Output(Vec<u8>),
    Closed(String),
}

pub enum Input {
    Data(Vec<u8>),
    Resize { cols: u32, rows: u32 },
}

pub struct Terminal {
    pub events: mpsc::Receiver<Event>,
    pub input: mpsc::Sender<Input>,
    pub services: SessionServices,
    cancel: watch::Sender<bool>,
}

impl Terminal {
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}

struct Handler {
    store: Arc<HarborStore>,
    endpoint: String,
    events: mpsc::Sender<Event>,
    cancel: watch::Receiver<bool>,
    rejection: Arc<OnceLock<String>>,
}

async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            return;
        }
        if *rx.borrow() {
            return;
        }
    }
}

impl Handler {
    async fn resolve(&self, fingerprint: &str) -> bool {
        let endpoint = self.endpoint.clone();
        let store = self.store.clone();
        let stored = match tokio::task::spawn_blocking(move || store.host_key(&endpoint)).await {
            Ok(Ok(v)) => v,
            _ => return false,
        };
        if let Some(pinned) = stored {
            if pinned == fingerprint {
                return true;
            }
            let _ = self.rejection.set(format!(
                "저장된 서버 키와 지문이 다릅니다. 새 지문: {fingerprint}"
            ));
            return false;
        }
        if *self.cancel.borrow() {
            return false;
        }
        let (tx, rx) = oneshot::channel();
        let ev = Event::Verify {
            endpoint: self.endpoint.clone(),
            fingerprint: fingerprint.to_string(),
            reply: tx,
        };
        let mut cancel = self.cancel.clone();
        tokio::select! {
            biased;
            r = self.events.send(ev) => {
                if r.is_err() {
                    return false;
                }
            }
            _ = wait_cancel(&mut cancel) => return false,
        }
        let accepted = tokio::select! {
            biased;
            r = rx => r.unwrap_or(false),
            _ = wait_cancel(&mut cancel) => return false,
        };
        if !accepted {
            return false;
        }
        if *self.cancel.borrow() {
            return false;
        }
        let endpoint = self.endpoint.clone();
        let fp = fingerprint.to_string();
        let store = self.store.clone();
        match tokio::task::spawn_blocking(move || store.trust(&endpoint, &fp)).await {
            Ok(Ok(())) => true,
            _ => {
                let _ = self.rejection.set(
                    "서버 키를 저장하지 못했거나 저장된 키가 바뀌어 연결을 중단했습니다.".into(),
                );
                false
            }
        }
    }
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key: &PublicKey = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate { .. } => return Ok(false),
        };
        let fp = key.fingerprint(HashAlg::Sha256).to_string();
        Ok(self.resolve(&fp).await)
    }
}

struct Settings {
    cols: u32,
    rows: u32,
    services: SessionServices,
}

struct Auth {
    user: String,
    password: Option<Zeroizing<String>>,
    key: Option<(std::path::PathBuf, Option<Zeroizing<String>>)>,
}

struct Profile {
    host: String,
    port: u16,
    auth: Auth,
    monitor: bool,
    forwards: Vec<LocalForward>,
}

/// Start one interactive terminal for a saved profile on the current Tokio runtime.
pub fn connect(
    store: Arc<HarborStore>,
    profile_id: String,
    supplied: Option<String>,
    cols: u32,
    rows: u32,
) -> Terminal {
    let (ev_tx, ev_rx) = mpsc::channel::<Event>(QUEUE);
    let (in_tx, in_rx) = mpsc::channel::<Input>(QUEUE);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let services = SessionServices::new(cancel_tx.clone());
    let ended = cancel_tx.clone();
    let settings = Settings {
        cols: if cols == 0 { 80 } else { cols },
        rows: if rows == 0 { 24 } else { rows },
        services: services.clone(),
    };

    let events = ev_tx.clone();
    tokio::spawn(async move {
        let msg = match drive(
            store,
            profile_id,
            supplied,
            settings,
            events.clone(),
            in_rx,
            cancel_rx,
        )
        .await
        {
            Ok(()) => "disconnected".to_string(),
            Err(e) => e,
        };
        ended.send_replace(true);
        let _ = events.send(Event::Closed(msg)).await;
    });

    Terminal {
        events: ev_rx,
        input: in_tx,
        services,
        cancel: cancel_tx,
    }
}

async fn drive(
    store: Arc<HarborStore>,
    profile_id: String,
    supplied: Option<String>,
    settings: Settings,
    events: mpsc::Sender<Event>,
    input: mpsc::Receiver<Input>,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut setup_cancel = cancel.clone();
    let setup = tokio::time::timeout(
        SETUP_TIMEOUT,
        setup(
            store,
            profile_id,
            supplied,
            &settings,
            events.clone(),
            &mut setup_cancel,
        ),
    );
    let established = tokio::select! {
        biased;
        r = setup => match r {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("connection timed out".to_string()),
        },
        _ = wait_cancel(&mut cancel) => return Ok(()),
    };

    let (session, channel, forwards) = established;
    let session = Arc::new(session);
    settings.services.attach(&session);

    tokio::select! {
        biased;
        _ = wait_cancel(&mut cancel) => { shutdown(&session).await; return Ok(()); }
        sent=events.send(Event::Ready) => { if sent.is_err() { return Ok(()); } }
    }

    let mut tunnels = tokio::task::JoinSet::new();
    for rule in forwards {
        tunnels.spawn(forward::serve(rule, session.clone(), events.clone()));
    }
    let result = tokio::select! {
        biased;
        _ = wait_cancel(&mut cancel) => Ok(()),
        r = pump(channel, &events, input) => r,
    };
    tunnels.shutdown().await;
    settings.services.end().await;
    shutdown(&session).await;
    result
}

async fn shutdown(session: &Handle<Handler>) {
    let _ = tokio::time::timeout(
        CLOSE_TIMEOUT,
        session.disconnect(russh::Disconnect::ByApplication, "", ""),
    )
    .await;
}

async fn setup(
    store: Arc<HarborStore>,
    profile_id: String,
    supplied: Option<String>,
    settings: &Settings,
    events: mpsc::Sender<Event>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(Handle<Handler>, Channel<client::Msg>, Vec<LocalForward>), String> {
    let Profile {
        host,
        port,
        auth,
        monitor,
        forwards,
    } = load_profile(store.clone(), &profile_id, supplied).await?;
    settings.services.configure_monitoring(monitor);
    let endpoint = host_key_id(&host, port);

    let rejection = Arc::new(OnceLock::<String>::new());
    let handler = Handler {
        rejection: rejection.clone(),
        store,
        endpoint,
        events,
        cancel: cancel.clone(),
    };

    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(KEEPALIVE),
        // Keep enough SSH receive credit for a pipelined SFTP download over a WAN.
        window_size: 8 * 1024 * 1024,
        ..Default::default()
    });

    let connect_fut = client::connect(config, (host.as_str(), port), handler);
    let mut session: Handle<Handler> = tokio::select! {
        biased;
        r = connect_fut => r.map_err(|_| rejection.get().cloned().unwrap_or_else(||"SSH 연결을 열 수 없습니다.".to_string()))?,
        _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
    };

    let authenticated = authenticate(&mut session, &auth, cancel).await?;
    if !authenticated {
        return Err("authentication failed".to_string());
    }

    let mut channel = tokio::select! {
        biased;
        r = session.channel_open_session() => r.map_err(|_| "channel open failed".to_string())?,
        _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
    };

    let pty_fut = channel.request_pty(
        true,
        "xterm-256color",
        settings.cols,
        settings.rows,
        0,
        0,
        &[],
    );
    tokio::select! {
        biased;
        r = pty_fut => r.map_err(|_| "pty request failed".to_string())?,
        _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
    };
    if !await_ack(&mut channel, cancel).await {
        return Err("pty rejected".to_string());
    }

    let shell_fut = channel.request_shell(true);
    tokio::select! {
        biased;
        r = shell_fut => r.map_err(|_| "shell request failed".to_string())?,
        _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
    };
    if !await_ack(&mut channel, cancel).await {
        return Err("shell rejected".to_string());
    }

    Ok((session, channel, forwards))
}

async fn await_ack(channel: &mut Channel<client::Msg>, cancel: &mut watch::Receiver<bool>) -> bool {
    loop {
        tokio::select! {
            biased;
            _ = wait_cancel(cancel) => return false,
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Success) => return true,
                Some(ChannelMsg::Failure) | Some(ChannelMsg::Close) => return false,
                Some(_) => {}
                None => return false,
            },
        }
    }
}

async fn load_profile(
    store: Arc<HarborStore>,
    profile_id: &str,
    supplied: Option<String>,
) -> Result<Profile, String> {
    let id = profile_id.to_string();
    let res = tokio::task::spawn_blocking(move || {
        store.with_login(
            &id,
            supplied.as_deref(),
            |profile: &serde_json::Value, secret: &str| {
                let host = profile
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing host"))?
                    .to_string();
                let port = profile
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|p| *p != 0)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid port"))?;
                let user = profile
                    .get("user")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing user"))?
                    .to_string();
                let auth_kind = profile
                    .get("auth")
                    .and_then(|v| v.as_str())
                    .unwrap_or("password")
                    .to_string();

                let mut password: Option<Zeroizing<String>> = None;
                let mut key: Option<(std::path::PathBuf, Option<Zeroizing<String>>)> = None;

                if auth_kind == "key" {
                    let kf = profile
                        .get("keyFile")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidData, "missing keyFile")
                        })?
                        .to_string();
                    key = Some((
                        std::path::PathBuf::from(kf),
                        (!secret.is_empty()).then(|| Zeroizing::new(secret.to_string())),
                    ));
                } else {
                    password = Some(Zeroizing::new(secret.to_string()));
                }

                Ok::<_, io::Error>(Profile {
                    host,
                    port,
                    auth: Auth {
                        user,
                        password,
                        key,
                    },
                    monitor: monitors_server(profile),
                    forwards: local_forwards(profile.get("localForwards"))?,
                })
            },
        )
    })
    .await
    .map_err(|_| "profile load failed".to_string())?
    .map_err(|_| "profile load failed".to_string())?;

    res.map_err(|error| format!("저장된 세션 설정을 읽을 수 없습니다. {error}"))
}

async fn authenticate(
    session: &mut Handle<Handler>,
    auth: &Auth,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    if let Some((path, pass)) = &auth.key {
        let key = load_key(path.clone(), pass.clone()).await?;
        let hash = tokio::select! {
            biased;
            r = session.best_supported_rsa_hash() => r.map_err(|_| "rsa negotiation failed".to_string())?,
            _ = wait_cancel(cancel) => return Ok(false),
        };
        let key_alg = PrivateKeyWithHashAlg::new(Arc::new(key), hash.flatten());
        let fut = session.authenticate_publickey(auth.user.clone(), key_alg);
        let res = tokio::select! {
            biased;
            r = fut => r.map_err(|_| "authentication failed".to_string())?,
            _ = wait_cancel(cancel) => return Ok(false),
        };
        return Ok(res.success());
    }

    if let Some(pw) = &auth.password {
        let fut = session.authenticate_password(auth.user.clone(), pw.as_str());
        let res = tokio::select! {
            biased;
            r = fut => r.map_err(|_| "authentication failed".to_string())?,
            _ = wait_cancel(cancel) => return Ok(false),
        };
        return Ok(res.success());
    }

    Err("no authentication method".to_string())
}

async fn load_key(
    path: std::path::PathBuf,
    pass: Option<Zeroizing<String>>,
) -> Result<PrivateKey, String> {
    tokio::task::spawn_blocking(move || {
        keys::load_secret_key(&path, pass.as_deref().map(|s| s.as_str()))
    })
    .await
    .map_err(|_| "key load failed".to_string())?
    .map_err(|_| "key load failed".to_string())
}

async fn pump(
    mut channel: Channel<client::Msg>,
    events: &mpsc::Sender<Event>,
    mut input: mpsc::Receiver<Input>,
) -> Result<(), String> {
    loop {
        tokio::select! {
            biased;
            cmd = input.recv() => {
                match cmd {
                    None => {
                        let _ = channel.close().await;
                        return Ok(());
                    }
                    Some(Input::Data(d)) => {
                        if channel.data_bytes(d).await.is_err() {
                            return Ok(());
                        }
                    }
                    Some(Input::Resize { cols, rows }) => {
                        if channel.window_change(cols, rows, 0, 0).await.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        if events.send(Event::Output(data.to_vec())).await.is_err() {
                            let _ = channel.close().await;
                            return Ok(());
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if events.send(Event::Output(data.to_vec())).await.is_err() {
                            let _ = channel.close().await;
                            return Ok(());
                        }
                    }
                    Some(ChannelMsg::Close) | Some(ChannelMsg::Eof) => {
                        return Ok(());
                    }
                    Some(_) => {}
                    None => return Ok(()),
                }
            }
        }
    }
}
