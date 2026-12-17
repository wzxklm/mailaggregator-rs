use std::{future::Future, io, time::Duration};

use io_imap::{
    client::{ImapClientAsync, ImapClientError},
    codec::{fragmentizer::Fragmentizer, imap_types::core::TagGenerator},
    coroutine::{ImapCoroutine, ImapCoroutineState, ImapYield},
};
use ma_net::MailStream;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

/// 单条响应的上限，防止异常服务器耗尽内存。
const MAX_RESPONSE: u32 = 100 * 1024 * 1024;
pub(super) const READ_BUFFER: usize = 16 * 1024;

/// 把 sans-I/O 的协议协程接到真实连接上。
///
/// 超时按“没有任何进展的时间”计算而不是整条命令，
/// 因此慢速网络上的大附件不会被误判为超时。
pub(super) struct Connection {
    pub(super) stream: MailStream,
    pub(super) fragmentizer: Fragmentizer,
    pub(super) tags: TagGenerator,
    stall_timeout: Duration,
}

impl Connection {
    pub(super) fn new(stream: MailStream, stall_timeout: Duration) -> Self {
        Self {
            stream,
            fragmentizer: Fragmentizer::new(MAX_RESPONSE),
            tags: TagGenerator::new(),
            stall_timeout,
        }
    }

    /// 读取数据。连接关闭视为错误，绝不当作空结果。
    pub(super) async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = timeout(self.stall_timeout, self.stream.read(buf))
            .await
            .map_err(|_| io::ErrorKind::TimedOut)??;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(n)
    }

    pub(super) async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        for chunk in bytes.chunks(64 * 1024) {
            timeout(self.stall_timeout, self.stream.write_all(chunk))
                .await
                .map_err(|_| io::ErrorKind::TimedOut)??;
        }
        timeout(self.stall_timeout, self.stream.flush())
            .await
            .map_err(|_| io::ErrorKind::TimedOut)?
    }
}

impl ImapClientAsync for Connection {
    // 必须显式声明 Send，否则基于它的默认方法无法在 tokio::spawn 中使用。
    #[allow(clippy::manual_async_fn)]
    fn run<C, T, E>(
        &mut self,
        mut coroutine: C,
    ) -> impl Future<Output = Result<T, ImapClientError>> + Send
    where
        C: ImapCoroutine<Yield = ImapYield, Return = Result<T, E>> + Send,
        T: Send,
        E: Send,
        ImapClientError: From<E>,
    {
        async move {
            let mut buf = vec![0u8; READ_BUFFER];
            let mut arg: Option<&[u8]> = None;
            let mut tag;
            loop {
                match coroutine.resume(&mut self.fragmentizer, arg.take()) {
                    ImapCoroutineState::Complete(result) => return Ok(result?),
                    ImapCoroutineState::Yielded(ImapYield::WantsTag) => {
                        tag = self.tags.generate();
                        arg = Some(tag.as_ref().as_bytes());
                    }
                    ImapCoroutineState::Yielded(ImapYield::WantsRead) => {
                        let n = self.read(&mut buf).await?;
                        arg = Some(&buf[..n]);
                    }
                    ImapCoroutineState::Yielded(ImapYield::WantsWrite(bytes)) => {
                        self.write(&bytes).await?;
                    }
                }
            }
        }
    }
}
