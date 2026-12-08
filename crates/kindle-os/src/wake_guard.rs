//! Periodic keep-awake worker (`WakeGuard`) shared by Kindle apps that reset
//! `powerd`'s idle timer while active downloads, syncs, or transfers run.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct WakeGuardConfig {
    pub thread_name: String,
    pub interval: Duration,
    pub reset_on_start: bool,
    pub join_on_drop: bool,
}

impl Default for WakeGuardConfig {
    fn default() -> Self {
        Self {
            thread_name: "kindle-wake-guard".to_owned(),
            interval: Duration::from_secs(60),
            reset_on_start: true,
            join_on_drop: true,
        }
    }
}

/// RAII keep-awake guard that invokes a caller-provided idle-timer reset
/// closure periodically until dropped (or until the closure returns an error).
pub struct WakeGuard {
    stop: Option<mpsc::Sender<()>>,
    worker: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
    join_on_drop: bool,
}

impl WakeGuard {
    pub fn spawn(
        config: WakeGuardConfig,
        mut reset_idle_timer: impl FnMut() -> Result<(), String> + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, receiver) = mpsc::channel();
        let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let worker_error = error.clone();
        let interval = config.interval;
        let reset_on_start = config.reset_on_start;
        let join_on_drop = config.join_on_drop;

        let worker = thread::Builder::new()
            .name(config.thread_name)
            .spawn(move || {
                let mut tick = || -> bool {
                    if let Err(failure) = reset_idle_timer() {
                        if let Ok(mut slot) = worker_error.lock() {
                            *slot = Some(failure);
                        }
                        false
                    } else {
                        true
                    }
                };
                if reset_on_start {
                    match receiver.try_recv() {
                        Ok(()) | Err(TryRecvError::Disconnected) => return,
                        Err(TryRecvError::Empty) => {}
                    }
                    if !tick() {
                        return;
                    }
                }
                loop {
                    match receiver.recv_timeout(interval) {
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            if !tick() {
                                return;
                            }
                        }
                    }
                }
            })?;

        Ok(Self {
            stop: Some(stop),
            worker: Some(worker),
            error,
            join_on_drop,
        })
    }

    pub fn failure(&self) -> Option<String> {
        self.error.lock().ok()?.clone()
    }

    /// Signal the worker to stop and wait up to `timeout` for it to exit.
    /// Returns `true` if the worker finished and was joined before `timeout`,
    /// or `false` if still running (retaining the handle without blocking).
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let Some(worker) = self.worker.as_ref() else {
            return true;
        };
        let deadline = std::time::Instant::now() + timeout;
        while !worker.is_finished() {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(5)));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        true
    }
}

impl Drop for WakeGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take()
            && self.join_on_drop
        {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wake_guard_resets_immediately_and_periodically_then_stops_on_drop() {
        let ticks = Arc::new(AtomicUsize::new(0));
        let counter = ticks.clone();
        let guard = WakeGuard::spawn(
            WakeGuardConfig {
                thread_name: "test-wake".into(),
                interval: Duration::from_millis(15),
                reset_on_start: true,
                join_on_drop: true,
            },
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("spawn wake guard");

        thread::sleep(Duration::from_millis(55));
        assert!(guard.failure().is_none());
        drop(guard);

        let count_at_drop = ticks.load(Ordering::SeqCst);
        assert!(count_at_drop >= 2, "expected >=2 ticks, got {count_at_drop}");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(ticks.load(Ordering::SeqCst), count_at_drop);
    }

    #[test]
    fn wake_guard_records_failure_and_exits_worker() {
        let guard = WakeGuard::spawn(
            WakeGuardConfig {
                interval: Duration::from_millis(10),
                reset_on_start: true,
                join_on_drop: true,
                ..Default::default()
            },
            || Err("powerd unavailable".to_owned()),
        )
        .expect("spawn failing wake guard");

        thread::sleep(Duration::from_millis(25));
        assert_eq!(guard.failure().as_deref(), Some("powerd unavailable"));
    }

    #[test]
    fn wake_guard_shutdown_respects_timeout_and_retains_handle_when_busy() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let mut guard = WakeGuard::spawn(
            WakeGuardConfig {
                interval: Duration::from_secs(60),
                reset_on_start: true,
                join_on_drop: false,
                ..Default::default()
            },
            move || {
                let _ = entered_tx.send(());
                thread::sleep(Duration::from_millis(80));
                Ok(())
            },
        )
        .expect("spawn slow wake guard");

        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("worker entered reset_idle_timer");
        assert!(!guard.shutdown(Duration::from_millis(15)));
        assert!(guard.shutdown(Duration::from_millis(250)));
    }
}
