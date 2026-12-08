use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use super::RenderOut;

const CONTROL_LIMIT: usize = 24;

#[derive(Default)]
pub(super) struct Mailbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

#[derive(Default)]
struct Pending {
    control: VecDeque<String>,
    latest_frame: Option<Arc<Vec<u8>>>,
    closed: bool,
}

pub(super) struct Receiver(Arc<Mailbox>);

pub(super) fn channel() -> (Arc<Mailbox>, Receiver) {
    let shared = Arc::new(Mailbox::default());
    (Arc::clone(&shared), Receiver(shared))
}

impl Mailbox {
    /// Slow readers skip outdated frames, while lifecycle events stay ordered.
    pub(super) fn send(&self, message: RenderOut) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if pending.closed {
            return false;
        }
        match message {
            RenderOut::Text(text) => {
                if pending.control.len() == CONTROL_LIMIT {
                    // Reconnect and replay the current lifecycle state rather
                    // than silently dropping control messages.
                    pending.closed = true;
                    pending.control.clear();
                    pending.latest_frame = None;
                } else {
                    pending.control.push_back(text);
                }
            }
            RenderOut::Frame(frame) => pending.latest_frame = Some(frame),
        }
        self.ready.notify_one();
        !pending.closed
    }

    pub(super) fn clear_frame(&self) {
        self.pending.lock().unwrap().latest_frame = None;
    }

    fn take(pending: &mut Pending) -> Option<RenderOut> {
        pending
            .control
            .pop_front()
            .map(RenderOut::Text)
            .or_else(|| pending.latest_frame.take().map(RenderOut::Frame))
    }
}

impl Receiver {
    pub(super) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<RenderOut, mpsc::RecvTimeoutError> {
        let mailbox = &self.0;
        let pending = mailbox.pending.lock().unwrap();
        let (mut pending, _) = mailbox
            .ready
            .wait_timeout_while(pending, timeout, |pending| {
                !pending.closed && pending.control.is_empty() && pending.latest_frame.is_none()
            })
            .unwrap();
        if pending.closed {
            return Err(mpsc::RecvTimeoutError::Disconnected);
        }
        Mailbox::take(&mut pending).ok_or(mpsc::RecvTimeoutError::Timeout)
    }

    #[cfg(test)]
    pub(super) fn try_recv(&self) -> Result<RenderOut, mpsc::RecvTimeoutError> {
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
    fn slow_reader_gets_control_then_only_newest_frame() {
        let (tx, rx) = channel();
        assert!(tx.send(RenderOut::Text("ready".into())));
        assert!(tx.send(RenderOut::Frame(Arc::new(vec![1]))));
        tx.clear_frame();
        assert!(tx.send(RenderOut::Text("loaded".into())));
        assert!(tx.send(RenderOut::Frame(Arc::new(vec![2]))));
        assert!(tx.send(RenderOut::Frame(Arc::new(vec![3]))));
        assert!(matches!(rx.try_recv(), Ok(RenderOut::Text(msg)) if msg == "ready"));
        assert!(matches!(rx.try_recv(), Ok(RenderOut::Text(msg)) if msg == "loaded"));
        assert!(matches!(rx.try_recv(), Ok(RenderOut::Frame(frame)) if *frame == [3]));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
    }
}
