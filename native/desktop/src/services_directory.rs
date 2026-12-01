use std::time::{Duration, Instant};

use tokio::{sync::oneshot, task::JoinHandle};

use crate::services_actions::Actions;

const PROBE_INTERVAL: Duration = Duration::from_millis(950);

struct Probe {
    task: JoinHandle<()>,
    reply: oneshot::Receiver<Option<String>>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(super) struct DirectoryWatch {
    probe: Option<Probe>,
    checked: Option<u64>,
    last_request: Option<Instant>,
    last_path: Option<String>,
    failures: u8,
}

impl DirectoryWatch {
    pub fn poll(&mut self, activity: Option<u64>, actions: &Actions) -> Option<String> {
        let Some(activity) = activity else {
            if self.probe.take().is_some() {
                self.checked = None;
            }
            return None;
        };
        if let Some(probe) = &mut self.probe {
            use oneshot::error::TryRecvError;
            let path = match probe.reply.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Closed) => None,
                Ok(path) => path,
            };
            self.probe.take();
            if let Some(path) = path {
                self.failures = 0;
                if self.last_path.as_ref() != Some(&path) {
                    self.last_path = Some(path.clone());
                    return Some(path);
                }
            } else {
                self.checked = None;
                self.failures += 1;
            }
        }
        if self.failures >= 2
            || self.checked == Some(activity)
            || self
                .last_request
                .is_some_and(|last| last.elapsed() < PROBE_INTERVAL)
        {
            return None;
        }
        let (service, runtime) = actions.session();
        let (send, reply) = oneshot::channel();
        let task = runtime.spawn(async move {
            let _ = send.send(service.terminal_directory().await);
        });
        self.probe = Some(Probe { task, reply });
        self.checked = Some(activity);
        self.last_request = Some(Instant::now());
        None
    }
}
