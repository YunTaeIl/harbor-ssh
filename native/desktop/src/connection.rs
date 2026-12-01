use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use harbor_profile_store::HarborStore;
use harbor_ssh_transport::{connect, Event, Input, SessionServices, Terminal};
use tokio::runtime::{Builder, Handle, Runtime};

/// Shared runtime + store for one desktop UI thread.
struct DesktopContext {
    runtime: Runtime,
    handle: Handle,
    store: Arc<HarborStore>,
    drains: Vec<tokio::task::JoinHandle<()>>,
}

impl DesktopContext {
    fn try_new() -> Result<Self, String> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| format!("런타임 생성 실패: {e}"))?;
        let handle = runtime.handle().clone();
        let store = Arc::new(HarborStore::open().map_err(|e| format!("저장소 열기 실패: {e}"))?);
        Ok(Self {
            runtime,
            handle,
            store,
            drains: Vec::new(),
        })
    }

    fn reap(&mut self) {
        self.drains.retain(|h| !h.is_finished());
    }
}

thread_local! {
    static CONTEXT: RefCell<Option<DesktopContext>> = const { RefCell::new(None) };
}

fn with_context<R>(f: impl FnOnce(&mut DesktopContext) -> R) -> Result<R, String> {
    CONTEXT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            // Lazy retry: only initialise on demand, propagate failure.
            *slot = Some(DesktopContext::try_new()?);
        }
        Ok(f(slot.as_mut().expect("context initialised")))
    })
}

/// Shared store for this UI thread (library + sessions share the file lock).
pub fn store() -> Result<Arc<HarborStore>, String> {
    with_context(|ctx| ctx.store.clone())
}

/// Called once after the last native window message loop exits.
pub fn shutdown() {
    let ctx = CONTEXT.with(|cell| cell.borrow_mut().take());
    if let Some(mut ctx) = ctx {
        let drains = std::mem::take(&mut ctx.drains);
        if !drains.is_empty() {
            let joined = async move {
                for h in drains {
                    let _ = h.await;
                }
            };
            let _ = ctx
                .runtime
                .block_on(async { tokio::time::timeout(Duration::from_secs(8), joined).await });
        }
        ctx.runtime.shutdown_timeout(Duration::from_secs(1));
    }
}

pub struct Connection {
    profile_id: String,
    terminal: Option<Terminal>,
    handle: Handle,
}

impl Connection {
    pub fn start(profile_id: String, cols: u16, rows: u16) -> Result<Self, String> {
        Self::with_credential(profile_id, None, cols, rows)
    }

    pub fn with_credential(
        profile_id: String,
        supplied: Option<String>,
        cols: u16,
        rows: u16,
    ) -> Result<Self, String> {
        let (store, handle) = with_context(|ctx| {
            ctx.reap();
            (ctx.store.clone(), ctx.handle.clone())
        })?;
        let terminal = {
            let _guard = handle.enter();
            connect(
                store,
                profile_id.clone(),
                supplied,
                u32::from(cols),
                u32::from(rows),
            )
        };
        Ok(Self {
            profile_id,
            terminal: Some(terminal),
            handle,
        })
    }

    pub fn recv(&mut self) -> Option<Event> {
        self.terminal.as_mut()?.events.try_recv().ok()
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.terminal
            .as_ref()
            .ok_or_else(|| "터미널이 종료되었습니다".to_string())?
            .input
            .try_send(Input::Data(bytes.to_vec()))
            .map_err(|_| "전송 큐가 가득 찼습니다".to_string())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.terminal
            .as_ref()
            .ok_or_else(|| "터미널이 종료되었습니다".to_string())?
            .input
            .try_send(Input::Resize {
                cols: u32::from(cols),
                rows: u32::from(rows),
            })
            .map_err(|_| "크기 변경 요청이 거부되었습니다".to_string())
    }

    pub fn cancel(&self) {
        if let Some(term) = self.terminal.as_ref() {
            term.cancel();
        }
    }

    pub fn services(&self) -> Option<(SessionServices, Handle, String)> {
        Some((
            self.terminal.as_ref()?.services.clone(),
            self.handle.clone(),
            self.profile_id.clone(),
        ))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let Some(mut term) = self.terminal.take() else {
            return;
        };
        term.cancel();
        let handle = self.handle.clone();
        let drain = handle.spawn(async move {
            // Drain until Closed or channel end, allowing SFTP cleanup.
            while let Some(ev) = term.events.recv().await {
                if matches!(ev, Event::Closed(_)) {
                    break;
                }
            }
        });
        // Register drain for shutdown(); ignore if context already gone.
        let _ = CONTEXT.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                if let Some(ctx) = slot.as_mut() {
                    ctx.reap();
                    ctx.drains.push(drain);
                }
            }
        });
    }
}
