use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use io_imap::{
    coroutine::{ImapCoroutine, ImapCoroutineState},
    rfc2177::idle::{ImapIdle, ImapIdleError, ImapIdleOptions, ImapIdleYield},
};
use tokio::{io::AsyncReadExt, sync::Notify, time::Instant};

use super::{
    ImapError,
    driver::{Connection, READ_BUFFER},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdleOutcome {
    /// 邮箱有变化，应当同步。
    Changed,
    /// 到达最长等待时间，应当重新进入 IDLE。
    Expired,
    /// 调用者要求停止。
    Stopped,
}

/// 从其他任务打断 IDLE。连接会正常收尾，之后仍可使用。
#[derive(Clone, Default)]
pub struct IdleStop(Arc<Notify>);

impl IdleStop {
    pub fn stop(&self) {
        self.0.notify_one();
    }
}

impl Connection {
    pub(super) async fn idle(
        &mut self,
        max: Duration,
        stop: &IdleStop,
    ) -> Result<IdleOutcome, ImapError> {
        let done = Arc::new(AtomicBool::new(false));
        // 到期由下面的计时器处理，协程自带的刷新间隔调到不会触发。
        let options = ImapIdleOptions {
            timeout: Some(max * 2),
        };
        let mut idle = ImapIdle::new(done.clone(), options);
        let deadline = Instant::now() + max;
        let mut outcome = None;
        let mut buf = vec![0u8; READ_BUFFER];
        let mut arg: Option<&[u8]> = None;
        let mut tag;

        loop {
            match idle.resume(&mut self.fragmentizer, arg.take()) {
                ImapCoroutineState::Complete(Ok(())) => {
                    return Ok(outcome.unwrap_or(IdleOutcome::Expired));
                }
                ImapCoroutineState::Complete(Err(err)) => return Err(classify(err)),
                ImapCoroutineState::Yielded(ImapIdleYield::WantsTag) => {
                    tag = self.tags.generate();
                    arg = Some(tag.as_ref().as_bytes());
                }
                ImapCoroutineState::Yielded(ImapIdleYield::WantsWrite(bytes)) => {
                    self.write(&bytes).await.map_err(io_error)?;
                }
                ImapCoroutineState::Yielded(ImapIdleYield::Event(event)) => {
                    // 只有状态文本（例如 "* OK Still here"）不算变化。
                    if !event.data.is_empty() {
                        outcome = Some(IdleOutcome::Changed);
                        done.store(true, Ordering::SeqCst);
                    }
                }
                ImapCoroutineState::Yielded(ImapIdleYield::WantsRead) => {
                    // 正在收尾时服务器必须及时回应，适用普通超时。
                    let read = if done.load(Ordering::SeqCst) {
                        Some(self.read(&mut buf).await)
                    } else {
                        tokio::select! {
                            read = self.stream.read(&mut buf) => Some(match read {
                                Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                                other => other,
                            }),
                            () = stop.0.notified() => {
                                outcome = Some(IdleOutcome::Stopped);
                                None
                            }
                            () = tokio::time::sleep_until(deadline) => {
                                outcome = Some(IdleOutcome::Expired);
                                None
                            }
                        }
                    };
                    match read {
                        Some(read) => {
                            let n = read.map_err(io_error)?;
                            arg = Some(&buf[..n]);
                        }
                        None => {
                            arg = None;
                            done.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
        }
    }
}

fn io_error(err: io::Error) -> ImapError {
    if err.kind() == io::ErrorKind::TimedOut {
        ImapError::Timeout
    } else {
        ImapError::Disconnected(Some(err))
    }
}

fn classify(err: ImapIdleError) -> ImapError {
    match err {
        ImapIdleError::No(status) | ImapIdleError::Bad(status) => ImapError::Rejected(status.text),
        other => ImapError::Disconnected(Some(io::Error::other(other.to_string()))),
    }
}
