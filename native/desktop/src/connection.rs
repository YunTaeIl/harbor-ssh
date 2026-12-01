use std::sync::Arc;
use tokio::runtime::Runtime;

use harbor_profile_store::HarborStore;
use harbor_ssh_transport::{connect, Event, Input, Terminal};

/// UI-thread adapter around an interactive SSH `Terminal`.
///
/// This module performs no UI calls; it only owns the async runtime and the
/// terminal handle, and exposes non-blocking enqueue/recv operations for the
/// Win32 UI thread to drive.
pub struct Connection {
    runtime: Option<Runtime>,
    terminal: Option<Terminal>,
}

impl Connection {
    /// Open the fixed Harbor profile store and connect an interactive session.
    pub fn start(profile_id: String, cols: u16, rows: u16) -> Result<Self, String> {
        let store =
            HarborStore::open().map_err(|e| format!("프로필 저장소를 열 수 없습니다: {e}"))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| format!("런타임 생성에 실패했습니다: {e}"))?;
        let terminal = {
            let _entered = runtime.enter();
            connect(Arc::new(store), profile_id, None, cols.into(), rows.into())
        };
        Ok(Self {
            runtime: Some(runtime),
            terminal: Some(terminal),
        })
    }

    /// Non-blocking receive of the next terminal event.
    pub fn recv(&mut self) -> Option<Event> {
        self.terminal
            .as_mut()
            .and_then(|t| t.events.try_recv().ok())
    }

    /// Enqueue raw input bytes without blocking the UI thread.
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        let terminal = self
            .terminal
            .as_ref()
            .ok_or_else(|| "세션이 종료되었습니다.".to_string())?;
        terminal
            .input
            .try_send(Input::Data(bytes.to_vec()))
            .map_err(|_| "입력 대기열이 가득 찼습니다. 잠시 후 다시 시도하세요.".to_string())
    }

    /// Request a terminal resize without blocking the UI thread.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let terminal = self
            .terminal
            .as_ref()
            .ok_or_else(|| "세션이 종료되었습니다.".to_string())?;
        terminal
            .input
            .try_send(Input::Resize {
                cols: cols.into(),
                rows: rows.into(),
            })
            .map_err(|_| "크기 변경 대기열이 가득 찼습니다. 잠시 후 다시 시도하세요.".to_string())
    }

    /// Cancel the session and drop the terminal handle.
    pub fn cancel(&self) {
        if let Some(terminal) = self.terminal.as_ref() {
            terminal.cancel();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(terminal) = self.terminal.as_ref() {
            terminal.cancel();
        }
        // Drop the terminal first so pending handles are released before the
        // runtime is torn down; avoids blocking shutdown on live tasks.
        drop(self.terminal.take());
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
