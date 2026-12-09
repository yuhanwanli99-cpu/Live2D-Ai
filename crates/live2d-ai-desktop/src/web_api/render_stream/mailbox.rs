use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

const CONTROL_LIMIT: usize = 24;

#[derive(Default)]
pub(super) struct Mailbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

#[derive(Default)]
struct Pending {
    control: VecDeque<String>,
    closed: bool,
}

pub(super) struct Receiver(Arc<Mailbox>);

pub(super) fn channel() -> (Arc<Mailbox>, Receiver) {
    let shared = Arc::new(Mailbox::default());
    (Arc::clone(&shared), Receiver(shared))
}

impl Mailbox {
    pub(super) fn send(&self, text: String) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if !pending.closed {
            if pending.control.len() == CONTROL_LIMIT {
                // 让积压的连接重连并接收最新舞台状态。
                pending.closed = true;
                pending.control.clear();
            } else {
                pending.control.push_back(text);
            }
        }
        self.ready.notify_one();
        !pending.closed
    }
}

impl Receiver {
    pub(super) fn recv_timeout(&self, timeout: Duration) -> Result<String, mpsc::RecvTimeoutError> {
        let mailbox = &self.0;
        let pending = mailbox.pending.lock().unwrap();
        let (mut pending, _) = mailbox
            .ready
            .wait_timeout_while(pending, timeout, |pending| {
                !pending.closed && pending.control.is_empty()
            })
            .unwrap();
        if pending.closed {
            return Err(mpsc::RecvTimeoutError::Disconnected);
        }
        pending
            .control
            .pop_front()
            .ok_or(mpsc::RecvTimeoutError::Timeout)
    }

    #[cfg(test)]
    pub(super) fn try_recv(&self) -> Result<String, mpsc::RecvTimeoutError> {
        self.recv_timeout(Duration::ZERO)
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().closed = true;
        self.0.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_messages_keep_order_and_overflow_closes_slow_reader() {
        let (tx, rx) = channel();
        assert!(tx.send("ready".into()));
        assert!(tx.send("surface".into()));
        assert!(tx.send("loaded".into()));
        assert_eq!(rx.try_recv().as_deref(), Ok("ready"));
        assert_eq!(rx.try_recv().as_deref(), Ok("surface"));
        assert_eq!(rx.try_recv().as_deref(), Ok("loaded"));
        assert_eq!(rx.try_recv(), Err(mpsc::RecvTimeoutError::Timeout));
        for index in 0..CONTROL_LIMIT {
            assert!(tx.send(index.to_string()));
        }
        assert!(!tx.send("error".into()));
        assert_eq!(rx.try_recv(), Err(mpsc::RecvTimeoutError::Disconnected));
    }
}
