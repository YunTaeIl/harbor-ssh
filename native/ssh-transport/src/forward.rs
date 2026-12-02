use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use harbor_profile_store::LocalForward;
use russh::client::Handle;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::{Event, Handler};

const MAX_CLIENTS: usize = 64;

pub(super) async fn serve(
    rule: LocalForward,
    session: Arc<Handle<Handler>>,
    events: mpsc::Sender<Event>,
) {
    let address = (Ipv4Addr::LOCALHOST, rule.listen_port);
    let listener = TcpListener::bind(address).await;
    let message = match &listener {
        Ok(_) => format!(
            "SSH 터널 127.0.0.1:{} → {}:{}",
            rule.listen_port, rule.target_host, rule.target_port
        ),
        Err(error) => format!(
            "SSH 터널 127.0.0.1:{} 열기 실패 — {error}",
            rule.listen_port
        ),
    };
    if events
        .send(Event::Output(format!("\r\n{message}\r\n").into_bytes()))
        .await
        .is_err()
    {
        return;
    }
    let Ok(listener) = listener else { return };
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS => {
                let Ok((socket, from)) = accepted else { return };
                clients.spawn(bridge(socket, from, session.clone(), rule.clone()));
            }
        }
    }
}

async fn bridge(
    mut socket: TcpStream,
    from: SocketAddr,
    session: Arc<Handle<Handler>>,
    rule: LocalForward,
) {
    let request = session.channel_open_direct_tcpip(
        rule.target_host,
        u32::from(rule.target_port),
        from.ip().to_string(),
        u32::from(from.port()),
    );
    if let Ok(Ok(channel)) = tokio::time::timeout(Duration::from_secs(20), request).await {
        let mut stream = channel.into_stream();
        let _ = copy_bidirectional(&mut socket, &mut stream).await;
    }
}
