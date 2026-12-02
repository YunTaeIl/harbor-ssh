//! Small safe Win32 GUI event-wake helper for terminal event streams.
//!
//! Each `Connection` owns a bounded `tokio::sync::mpsc::Receiver`. The UI thread
//! polls that receiver with `Receiver::poll_recv` and, on `Poll::Pending`,
//! registers the waker stored in our `Notifier`. When a producer enqueues an
//! item (or an initial subscribe / batch flush happens), `schedule` posts a
//! single `EVENT_READY` message to the owner window. The message carries no
//! payload: all data stays in the channel.
//!
//! No worker threads, no retained receivers outside the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use tokio::sync::mpsc::Receiver;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Custom message posted to the owner window when the receiver may have data.
pub(super) const EVENT_READY: u32 = WM_APP + 117;

/// Waker implementation. Holds the owner HWND as a plain integer so that the
/// type is `Send + Sync` regardless of `HWND`'s auto-trait status. The
/// `enabled` flag guards against posting to a window that has dropped its
/// notifier (stale pointer).
struct Notifier {
    owner: usize,
    enabled: AtomicBool,
}

impl Notifier {
    #[inline]
    fn post(&self) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        // Fire-and-forget; no data/pointers cross the boundary. Failure is
        // benign: the GUI timer fallback will still wake us.
        let hwnd = self.owner as HWND;
        unsafe {
            let _ = PostMessageW(hwnd, EVENT_READY, 0, 0);
        }
    }
}

impl Wake for Notifier {
    fn wake(self: Arc<Self>) {
        self.post();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.post();
    }
}

/// GUI-side helper. Owns an `Arc<Notifier>` and a cached `Waker` derived from
/// it. Must live on the UI thread.
pub(super) struct WindowWake {
    notifier: Arc<Notifier>,
    waker: Waker,
}

impl WindowWake {
    /// Create a wake helper for the given owner window.
    pub fn new(hwnd: HWND) -> Self {
        let notifier = Arc::new(Notifier {
            owner: hwnd as usize,
            enabled: AtomicBool::new(true),
        });
        let waker = Waker::from(Arc::clone(&notifier));
        Self { notifier, waker }
    }

    /// Post `EVENT_READY` to the owner. Safe to call repeatedly; only one
    /// message needs to be pending at a time, and duplicate posts are harmless.
    pub fn schedule(&self) {
        self.notifier.post();
    }

    /// Poll the receiver once. Returns `Some(value)` if a message is ready,
    /// otherwise `None` after ensuring a wake has been scheduled for the next
    /// time data arrives.
    ///
    /// The receiver must not be moved off the UI thread; it is borrowed here
    /// only for the duration of the poll.
    pub fn next<T>(&self, receiver: &mut Receiver<T>) -> Option<T> {
        match receiver.poll_recv(&mut Context::from_waker(&self.waker)) {
            Poll::Ready(event) => event,
            Poll::Pending => None,
        }
    }
}

impl Drop for WindowWake {
    fn drop(&mut self) {
        // Disable further posts from any clone of the waker that may still be
        // alive (e.g. registered with the receiver). This prevents stale
        // PostMessageW calls targeting a recycled HWND.
        self.notifier.enabled.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;
    use windows_sys::core::w;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    #[test]
    fn producer_wakes_only_the_bound_window_and_idle_poll_stays_idle() {
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            let (sender, mut receiver) = mpsc::channel(4);
            let wake = WindowWake::new(hwnd);
            let posted = || {
                let mut msg = MSG::default();
                PeekMessageW(&mut msg, hwnd, EVENT_READY, EVENT_READY, PM_REMOVE) != 0
            };
            assert_eq!(wake.next(&mut receiver), None);
            assert!(!posted());
            std::thread::scope(|scope| {
                scope.spawn(|| sender.try_send(7).unwrap());
            });
            assert!(posted());
            assert_eq!(wake.next(&mut receiver), Some(7));
            assert_eq!(wake.next(&mut receiver), None);
            assert!(!posted());
            drop(wake);
            sender.try_send(8).unwrap();
            assert!(!posted());
            DestroyWindow(hwnd);
        }
    }
}
