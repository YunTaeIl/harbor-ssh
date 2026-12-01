use super::terminal_wake::WindowWake;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;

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
    pending: RefCell<PendingInput>,
    wake: WindowWake,
}

#[derive(Default)]
struct PendingInput {
    queue: VecDeque<Input>,
    bytes: usize,
}

impl PendingInput {
    fn flush(&mut self, sender: &tokio::sync::mpsc::Sender<Input>) -> Result<(), String> {
        use tokio::sync::mpsc::error::TrySendError;
        while let Some(message) = self.queue.pop_front() {
            let size = match &message {
                Input::Data(data) => data.len(),
                Input::Resize { .. } => 0,
            };
            match sender.try_send(message) {
                Ok(()) => self.bytes -= size,
                Err(TrySendError::Full(message)) => {
                    self.queue.push_front(message);
                    break;
                }
                Err(TrySendError::Closed(_)) => {
                    self.queue.clear();
                    self.bytes = 0;
                    return Err("세션 연결이 종료되었습니다.".into());
                }
            }
        }
        Ok(())
    }

    fn enqueue(
        &mut self,
        sender: &tokio::sync::mpsc::Sender<Input>,
        message: Input,
    ) -> Result<(), String> {
        self.flush(sender)?;
        match message {
            Input::Data(bytes) => {
                if bytes.len() > (16 * 1024 * 1024usize).saturating_sub(self.bytes) {
                    return Err("입력 대기열이 가득 찼습니다. 잠시 후 다시 시도하세요.".into());
                }
                self.bytes += bytes.len();
                if let Some(Input::Data(tail)) = self.queue.back_mut() {
                    tail.extend_from_slice(&bytes);
                } else {
                    self.queue.push_back(Input::Data(bytes));
                }
            }
            size @ Input::Resize { .. } => {
                if matches!(self.queue.back(), Some(Input::Resize { .. })) {
                    self.queue.pop_back();
                }
                self.queue.push_back(size);
            }
        }
        self.flush(sender)
    }
}

impl Connection {
    pub fn start(hwnd: HWND, profile_id: String, cols: u16, rows: u16) -> Result<Self, String> {
        Self::with_credential(hwnd, profile_id, None, cols, rows)
    }

    pub fn with_credential(
        hwnd: HWND,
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
        let wake = WindowWake::new(hwnd);
        wake.schedule();
        Ok(Self {
            wake,
            profile_id,
            terminal: Some(terminal),
            handle,
            pending: RefCell::default(),
        })
    }

    pub fn recv(&mut self) -> Option<Event> {
        let terminal = self.terminal.as_mut()?;
        let _ = self.pending.get_mut().flush(&terminal.input);
        self.wake.next(&mut terminal.events)
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        let terminal = self.terminal.as_ref().ok_or("터미널이 종료되었습니다")?;
        self.pending
            .borrow_mut()
            .enqueue(&terminal.input, Input::Data(bytes.to_vec()))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let terminal = self.terminal.as_ref().ok_or("터미널이 종료되었습니다")?;
        self.pending.borrow_mut().enqueue(
            &terminal.input,
            Input::Resize {
                cols: u32::from(cols),
                rows: u32::from(rows),
            },
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_input_keeps_key_order_and_the_latest_resize() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let mut pending = PendingInput::default();
        for text in [b"a", b"b", b"c"] {
            pending.enqueue(&tx, Input::Data(text.to_vec())).unwrap();
        }
        for cols in [10, 12] {
            pending
                .enqueue(&tx, Input::Resize { cols, rows: 8 })
                .unwrap();
        }
        assert!(matches!(rx.try_recv(),Ok(Input::Data(bytes)) if bytes==b"a"));
        pending.flush(&tx).unwrap();
        assert!(matches!(rx.try_recv(),Ok(Input::Data(bytes)) if bytes==b"bc"));
        pending.flush(&tx).unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Input::Resize { cols: 12, rows: 8 })
        ));
        assert_eq!(pending.bytes, 0);
        assert!(pending.queue.is_empty());
    }
}
