//! Bounded exec requests on an authenticated SSH connection.
use std::sync::Arc;
use std::time::Duration;

use russh::client::{Handle, Handler};
use russh::ChannelMsg;
use tokio::sync::{oneshot, watch, Mutex};

const PROBE_BUDGET: Duration = Duration::from_secs(9);
const STDOUT_UTF16_CAP: usize = 16_384;

pub(crate) async fn collect<H: Handler + 'static>(
    session: &Arc<Handle<H>>,
    gate: &Arc<Mutex<()>>,
    command: String,
    mut cancel: watch::Receiver<bool>,
) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + PROBE_BUDGET;
    let permit = tokio::select! {
        biased;
        _ = crate::wait_cancel(&mut cancel) => return Err("SSH 조회가 중단되었습니다.".into()),
        result = tokio::time::timeout_at(deadline, Arc::clone(gate).lock_owned()) =>
            result.map_err(|_| "SSH 응답 시간 초과".to_string())?,
    };
    let (mut tx, rx) = oneshot::channel::<Result<String, String>>();
    let session = Arc::clone(session);
    let mut worker_cancel = cancel.clone();
    tokio::spawn(async move {
        // Keep a late confirmation alive so the channel can be closed even
        // after its requester has timed out. Only one open can be pending.
        let mut channel = tokio::select! {
            biased;
            _ = crate::wait_cancel(&mut worker_cancel) => return,
            result = session.channel_open_session() => match result {
                Ok(channel) => channel,
                Err(_) => {
                    let _ = tx.send(Err("SSH 채널 열기 실패".into()));
                    return;
                }
            }
        };
        drop(permit);
        if tx.is_closed() || tokio::time::Instant::now() >= deadline {
            let _ = tokio::time::timeout(Duration::from_millis(250), channel.close()).await;
            let _ = tx.send(Err("SSH 조회가 중단되었습니다.".into()));
            return;
        }
        let result = tokio::select! {
            biased;
            _ = tx.closed() => Err("SSH 조회가 중단되었습니다.".into()),
            _ = crate::wait_cancel(&mut worker_cancel) => Err("SSH 조회가 중단되었습니다.".into()),
            r = read_probe(&mut channel, &command) => r,
        };
        if result.is_err() {
            let _ = tokio::time::timeout(Duration::from_millis(250), channel.close()).await;
        }
        let _ = tx.send(result);
    });
    tokio::select! {
        biased;
        _ = crate::wait_cancel(&mut cancel) => Err("SSH 조회가 중단되었습니다.".into()),
        r = tokio::time::timeout_at(deadline, rx) => match r {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => Err("SSH 조회 채널이 종료되었습니다.".into()),
            Err(_) => Err("SSH 응답 시간 초과".into()),
        },
    }
}

async fn read_probe(
    chan: &mut russh::Channel<russh::client::Msg>,
    command: &str,
) -> Result<String, String> {
    let mut stdout = Vec::new();
    let mut success = false;

    chan.exec(true, command.as_bytes())
        .await
        .map_err(|_| "SSH 명령 실행 실패".to_string())?;
    loop {
        match chan.wait().await {
            Some(ChannelMsg::Failure) => return Err("SSH 명령 거부됨".to_string()),
            Some(ChannelMsg::Success) => {
                success = true;
            }
            Some(ChannelMsg::Data { data }) => {
                if stdout.len() + data.len() > STDOUT_UTF16_CAP * 3 {
                    return Err("SSH 출력 크기 초과".to_string());
                }
                stdout.extend_from_slice(&data);
            }
            Some(ChannelMsg::ExtendedData { .. }) | Some(ChannelMsg::Eof) => {}
            Some(ChannelMsg::Close) | None => {
                return if success {
                    let output = String::from_utf8_lossy(&stdout);
                    if output.encode_utf16().count() > STDOUT_UTF16_CAP {
                        return Err("SSH 출력 크기 초과".to_string());
                    }
                    Ok(output.into_owned())
                } else {
                    Err("SSH 명령 실행 실패".to_string())
                };
            }
            Some(_) => {}
        }
    }
}
