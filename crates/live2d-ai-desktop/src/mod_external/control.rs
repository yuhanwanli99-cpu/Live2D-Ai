//! 可选的进程命令与响应。阻塞的管道写入由单独线程处理。

use std::io::Write;
use std::process::ChildStdin;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use live2d_ai_mod_protocol::{CallRequest, CallResponse, ProtocolError};
use serde_json::Value;

pub(super) struct Control {
    requests: mpsc::SyncSender<Vec<u8>>,
    replies: Mutex<mpsc::Receiver<CallResponse>>,
    next: std::sync::atomic::AtomicU64,
}

impl Control {
    pub(super) fn new(mut input: ChildStdin) -> (Self, mpsc::SyncSender<CallResponse>) {
        let (requests, queued) = mpsc::sync_channel::<Vec<u8>>(1);
        let (reply, replies) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            for data in queued {
                if input.write_all(&data).is_err() || input.flush().is_err() {
                    break;
                }
            }
        });
        (
            Self {
                requests,
                replies: Mutex::new(replies),
                next: 1.into(),
            },
            reply,
        )
    }

    pub(super) fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProtocolError> {
        let unavailable =
            || ProtocolError::new("command_unavailable", "功能包无响应或正在处理请求");
        let replies = self.replies.try_lock().map_err(|_| unavailable())?;
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = CallRequest {
            id,
            method: method.to_owned(),
            params,
        };
        let mut bytes = serde_json::to_vec(&request).map_err(|_| unavailable())?;
        if bytes.len() > 1024 * 1024 {
            return Err(ProtocolError::new("bad_request", "命令超过大小限制"));
        }
        bytes.push(b'\n');
        self.requests.try_send(bytes).map_err(|_| unavailable())?;
        let deadline = Instant::now() + timeout;
        loop {
            let reply = replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| unavailable())?;
            if reply.id == id {
                return if reply.ok {
                    Ok(reply.result)
                } else {
                    Err(reply.error.unwrap_or_else(unavailable))
                };
            }
        }
    }
}
