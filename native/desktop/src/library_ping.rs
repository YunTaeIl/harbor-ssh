use std::{
    cell::RefCell,
    collections::HashSet,
    net::{SocketAddr, ToSocketAddrs},
    ptr::null,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET6, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6, SOCKADDR_IN6_0},
};

const TIMEOUT_MS: u32 = 500;
const WORKERS: usize = 12;

#[derive(Default)]
struct PingState {
    active: Option<mpsc::Receiver<(String, bool)>>,
    replies: HashSet<String>,
}

thread_local! {
    static STATE: RefCell<PingState> = RefCell::default();
}

pub(super) fn host_key(host: &str) -> String {
    host.trim()
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or_else(|| host.trim())
        .to_ascii_lowercase()
}

pub(super) fn reachable(host: &str) -> bool {
    let key = host_key(host);
    STATE.with(|state| state.borrow().replies.contains(&key))
}

pub(super) fn running() -> bool {
    STATE.with(|state| state.borrow().active.is_some())
}

pub(super) fn start(hosts: HashSet<String>) -> bool {
    if hosts.is_empty() {
        return false;
    }
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.active.is_some() {
            return false;
        }
        state.replies.retain(|host| !hosts.contains(host));
        let (tx, rx) = mpsc::channel();
        state.active = Some(rx);
        let hosts: Vec<_> = hosts.into_iter().collect();
        std::thread::spawn(move || {
            let next = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..WORKERS.min(hosts.len()) {
                    scope.spawn(|| {
                        while let Some(host) = hosts.get(next.fetch_add(1, Ordering::Relaxed)) {
                            if tx.send((host.clone(), ping(host))).is_err() {
                                break;
                            }
                        }
                    });
                }
            });
        });
        true
    })
}

pub(super) fn poll() -> (bool, bool) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(job) = state.active.take() else {
            return (false, false);
        };
        let mut changed = false;
        loop {
            match job.try_recv() {
                Ok((host, true)) => {
                    changed |= state.replies.insert(host);
                }
                Ok((_, false)) => {}
                Err(mpsc::TryRecvError::Empty) => {
                    state.active = Some(job);
                    return (true, changed);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return (false, changed);
                }
            }
        }
    })
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { IcmpCloseHandle(self.0) };
    }
}

fn ping(host: &str) -> bool {
    let Ok(addresses) = (host, 0).to_socket_addrs() else {
        return false;
    };
    let mut first = None;
    let mut alternate = None;
    for address in addresses {
        let ip = address.ip();
        if ip.is_unspecified()
            || ip.is_multicast()
            || matches!(ip, std::net::IpAddr::V4(ip) if ip.is_broadcast())
        {
            continue;
        }
        if let Some(primary) = first {
            if address.is_ipv4() != SocketAddr::is_ipv4(&primary) {
                alternate = Some(address);
                break;
            }
        } else {
            first = Some(address);
        }
    }
    first.into_iter().chain(alternate).any(echo)
}

fn echo(address: SocketAddr) -> bool {
    // The native reply structs need pointer alignment and room for the ICMP error payload.
    let mut reply = [0u64; 16];
    let buffer = reply.as_mut_ptr().cast();
    let size = size_of_val(&reply) as u32;
    let payload = b"Harbor";
    let data = payload.as_ptr().cast();
    let len = payload.len() as u16;
    unsafe {
        let handle = if address.is_ipv4() {
            IcmpCreateFile()
        } else {
            Icmp6CreateFile()
        };
        if handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let handle = Handle(handle);
        match address {
            SocketAddr::V4(address) => {
                let destination = u32::from_ne_bytes(address.ip().octets());
                IcmpSendEcho(
                    handle.0,
                    destination,
                    data,
                    len,
                    null(),
                    buffer,
                    size,
                    TIMEOUT_MS,
                ) != 0
                    && (*buffer.cast::<ICMP_ECHO_REPLY>()).Status == IP_SUCCESS
            }
            SocketAddr::V6(address) => {
                let source = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    ..Default::default()
                };
                let destination = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_addr: IN6_ADDR {
                        u: IN6_ADDR_0 {
                            Byte: address.ip().octets(),
                        },
                    },
                    Anonymous: SOCKADDR_IN6_0 {
                        sin6_scope_id: address.scope_id(),
                    },
                    ..Default::default()
                };
                Icmp6SendEcho2(
                    handle.0,
                    std::ptr::null_mut(),
                    None,
                    null(),
                    &source,
                    &destination,
                    data,
                    len,
                    null(),
                    buffer,
                    size,
                    TIMEOUT_MS,
                ) != 0
                    && (*buffer.cast::<ICMPV6_ECHO_REPLY_LH>()).Status == IP_SUCCESS
            }
        }
    }
}
