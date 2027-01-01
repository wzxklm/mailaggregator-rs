//! 阅读邮件：正文、附件、内嵌图片和远程图片。

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use ma_mail::{
    html::{Resource, Sanitized, from_text, sanitize},
    imap::Flag,
};
use ma_store::{
    AttachmentInfo, FolderInfo, MessageDetail, MessageInfo, MessageQuery, folders, messages,
};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::{Engine, EngineError, http::read_body};

const MAX_IMAGE: usize = 10 * 1024 * 1024;

/// 可以显示的邮件。`body` 已经净化。
pub struct MessageView {
    pub detail: MessageDetail,
    pub body: Sanitized,
    /// 正文是网页格式，而不是由纯文本转换而来。
    pub is_html: bool,
}

impl Engine {
    pub async fn folders(&self, account: i64) -> Result<Vec<FolderInfo>, EngineError> {
        Ok(self
            .shared()
            .db
            .read(move |conn| folders::list(conn, account))
            .await?)
    }

    pub async fn messages(&self, query: MessageQuery) -> Result<Vec<MessageInfo>, EngineError> {
        Ok(self
            .shared()
            .db
            .read(move |conn| messages::list(conn, &query))
            .await?)
    }

    /// 打开一封邮件，本地没有正文时从服务器下载。
    pub async fn open_message(&self, id: i64) -> Result<MessageView, EngineError> {
        let mut detail = self.load_message(id).await?;
        let body = detail.body.take().unwrap_or_default();
        // 净化大邮件需要较长时间，不能占用网络任务的线程。
        let sanitized = tokio::task::spawn_blocking(move || match (body.html, body.text) {
            (Some(html), _) if !html.trim().is_empty() => (sanitize(&html), true),
            (_, text) => (from_text(&text.unwrap_or_default()), false),
        });
        let (body, is_html) = sanitized.await.map_err(|_| EngineError::Interrupted)?;
        // 标为内嵌却没有在正文中出现的图片，仍要让用户看到。
        for attachment in &mut detail.attachments {
            attachment.inline &= attachment.content_id.as_ref().is_some_and(|id| {
                body.resources
                    .iter()
                    .any(|r| matches!(r, Resource::Embedded(used) if used == id))
            });
        }
        Ok(MessageView {
            detail,
            body,
            is_html,
        })
    }

    pub(crate) async fn load_message(&self, id: i64) -> Result<MessageDetail, EngineError> {
        let detail = self
            .shared()
            .db
            .read(move |conn| messages::detail(conn, id))
            .await?;
        if detail.body.is_some() {
            return Ok(detail);
        }
        self.jobs(detail.info.account_id)?
            .run(move |worker| Box::pin(worker.load_body(id)))
            .await
    }

    pub async fn attachment(&self, id: i64) -> Result<AttachmentInfo, EngineError> {
        Ok(self
            .shared()
            .db
            .read(move |conn| messages::attachment(conn, id))
            .await?)
    }

    pub async fn download(&self, attachment: i64) -> Result<Vec<u8>, EngineError> {
        let (info, account) = self
            .shared()
            .db
            .read(move |conn| {
                let info = messages::attachment(conn, attachment)?;
                let account = messages::info(conn, info.message_id)?.account_id;
                Ok((info, account))
            })
            .await?;
        self.jobs(account)?
            .run(move |worker| Box::pin(worker.download(info)))
            .await
    }

    pub async fn set_read(&self, ids: &[i64], read: bool) -> Result<(), EngineError> {
        self.set_flag(ids, Flag::Seen, read).await
    }

    pub async fn set_flagged(&self, ids: &[i64], flagged: bool) -> Result<(), EngineError> {
        self.set_flag(ids, Flag::Flagged, flagged).await
    }

    async fn set_flag(&self, ids: &[i64], flag: Flag, on: bool) -> Result<(), EngineError> {
        for (account, ids) in self.by_account(ids).await? {
            self.jobs(account)?
                .run(move |worker| Box::pin(worker.set_flag(ids, flag, on)))
                .await?;
        }
        Ok(())
    }

    pub async fn move_messages(&self, ids: &[i64], folder: i64) -> Result<(), EngineError> {
        let groups = self.by_account(ids).await?;
        if groups.len() > 1 {
            return Err(EngineError::CrossAccount);
        }
        for (account, ids) in groups {
            self.jobs(account)?
                .run(move |worker| Box::pin(worker.move_to(ids, folder)))
                .await?;
        }
        Ok(())
    }

    /// 移入“已删除”，已在其中的则永久删除。
    /// 账号没有“已删除”文件夹时返回错误，用户确认后再以 `permanent` 调用。
    pub async fn delete_messages(&self, ids: &[i64], permanent: bool) -> Result<(), EngineError> {
        for (account, ids) in self.by_account(ids).await? {
            self.jobs(account)?
                .run(move |worker| Box::pin(worker.delete(ids, permanent)))
                .await?;
        }
        Ok(())
    }

    pub async fn load_older(&self, folder: i64) -> Result<(), EngineError> {
        let account = self.folder(folder).await?.account_id;
        self.jobs(account)?
            .run(move |worker| Box::pin(worker.load_older(folder)))
            .await
    }

    /// 立即同步一个文件夹并等待完成。
    pub async fn sync_folder(&self, folder: i64) -> Result<(), EngineError> {
        let account = self.folder(folder).await?.account_id;
        self.jobs(account)?.sync(Some(folder)).await
    }

    /// 立即同步账号的文件夹列表和全部文件夹。
    pub async fn sync_account(&self, account: i64) -> Result<(), EngineError> {
        self.jobs(account)?.sync(None).await
    }

    async fn folder(&self, id: i64) -> Result<FolderInfo, EngineError> {
        Ok(self
            .shared()
            .db
            .read(move |conn| folders::get(conn, id))
            .await?)
    }

    async fn by_account(&self, ids: &[i64]) -> Result<Vec<(i64, Vec<i64>)>, EngineError> {
        let ids = ids.to_vec();
        Ok(self
            .shared()
            .db
            .read(move |conn| {
                let mut groups: Vec<(i64, Vec<i64>)> = Vec::new();
                for (folder, items) in messages::locate(conn, &ids)? {
                    let account = folders::get(conn, folder)?.account_id;
                    let ids = items.into_iter().map(|(id, _)| id);
                    match groups.iter_mut().find(|(known, _)| *known == account) {
                        Some((_, list)) => list.extend(ids),
                        None => groups.push((account, ids.collect())),
                    }
                }
                Ok(groups)
            })
            .await?)
    }

    /// 代替邮件正文加载远程图片，只在用户允许后调用。
    ///
    /// 使用账号的代理，不携带 cookie 和来源地址，并且拒绝访问内网。
    pub async fn remote_image(
        &self,
        account: i64,
        url: &Url,
    ) -> Result<(&'static str, Vec<u8>), EngineError> {
        check_url(url)?;
        let mut settings = self.account(account).await?.settings;
        self.shared().unseal_proxy(account, &mut settings).await?;
        let proxy = match settings.proxy {
            // 每张图片都会来到这里，不需要登录时省去这次协商。
            Some(proxy) if proxy.username.is_some() => {
                Some(proxy.negotiate().await.map_err(EngineError::Proxy)?)
            }
            other => other,
        };
        let client = image_client(self.shared().tls.clone(), proxy.as_ref())?;
        let fetch = async {
            let response = client.get(url.clone()).send().await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            read_body(response, MAX_IMAGE, |_| ()).await.ok()
        };
        let body = tokio::time::timeout(Duration::from_secs(30), fetch)
            .await
            .ok()
            .flatten()
            .ok_or(EngineError::Image)?;
        let kind = image_type(&body).ok_or(EngineError::Image)?;
        Ok((kind, body))
    }
}

fn image_client(
    tls: Arc<rustls::ClientConfig>,
    proxy: Option<&ma_net::Socks5Proxy>,
) -> Result<reqwest::Client, EngineError> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 || check_url(attempt.url()).is_err() {
            attempt.stop()
        } else {
            attempt.follow()
        }
    });
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(rustls::ClientConfig::clone(&tls))
        .no_proxy()
        .user_agent("Mozilla/5.0")
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .redirect(redirect)
        .dns_resolver(PublicResolver);
    if let Some(proxy) = proxy {
        // 域名由代理解析，内网地址的限制只能检查直接写出的 IP。
        builder = builder.proxy(proxy.for_http().map_err(EngineError::Http)?);
    }
    builder.build().map_err(EngineError::Http)
}

fn check_url(url: &Url) -> Result<(), EngineError> {
    let allowed = matches!(url.scheme(), "http" | "https")
        && match url.host() {
            Some(Host::Domain(name)) => {
                let name = name.trim_end_matches('.').to_ascii_lowercase();
                name.contains('.') && !name.ends_with(".localhost") && !name.ends_with(".local")
            }
            Some(Host::Ipv4(ip)) => is_public(ip.into()),
            Some(Host::Ipv6(ip)) => is_public(ip.into()),
            None => false,
        };
    allowed.then_some(()).ok_or(EngineError::Image)
}

/// 邮件可以指定任意图片地址，不能借此探测用户的内网。
///
/// 198.18.0.0/15 不算内网：常见的代理软件用它作为虚拟地址。
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b)))
        }
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                // NAT64 和 6to4 可以内嵌 IPv4 内网地址。
                || (first == 0x64 && second == 0xff9b)
                || first == 0x2002)
        }
    }
}

/// 在建立连接时过滤解析结果，避免检查之后地址又发生变化。
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = found.filter(|a| is_public(a.ip())).collect();
            if allowed.is_empty() {
                return Err("address is not public".into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// 按内容判断类型，不相信服务器或邮件自称的类型。
pub fn image_type(data: &[u8]) -> Option<&'static str> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] => "image/bmp",
        [0, 0, 1, 0, ..] => "image/x-icon",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        [
            _,
            _,
            _,
            _,
            b'f',
            b't',
            b'y',
            b'p',
            b'a',
            b'v',
            b'i',
            b'f' | b's',
            ..,
        ] => "image/avif",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_rejected() {
        for url in [
            "http://127.0.0.1/a.png",
            "http://2130706433/a.png",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data",
            "http://100.100.100.200/",
            "http://[::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[fd00::1]/",
            "http://localhost/",
            "http://router/",
            "http://nas.local/",
            "file:///etc/passwd",
        ] {
            assert!(check_url(&url.parse().unwrap()).is_err(), "{url}");
        }
        for url in ["https://example.com/a.png", "http://93.184.216.34/"] {
            assert!(check_url(&url.parse().unwrap()).is_ok(), "{url}");
        }
    }

    #[test]
    fn only_real_images_are_accepted() {
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(image_type(b"<svg onload=x>"), None);
        assert_eq!(image_type(b""), None);
    }
}
