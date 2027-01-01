use std::{sync::Arc, time::Duration};

use reqwest::ClientBuilder;
use rustls::ClientConfig;

use crate::Socks5Proxy;

/// 构造 HTTP 客户端。与邮件连接使用同一份 TLS 配置和同一个代理。
///
/// 不读取系统代理设置：是否走代理只由账号设置决定，避免流量走向与用户预期不一致。
pub fn http_client(
    tls: &Arc<ClientConfig>,
    proxy: Option<&Socks5Proxy>,
) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = builder(tls);
    if let Some(Socks5Proxy { host, port }) = proxy {
        // socks5h：域名交给代理解析。
        builder = builder.proxy(reqwest::Proxy::all(format!("socks5h://{host}:{port}"))?);
    }
    builder.build()
}

/// 下载大文件的客户端，总是直连。不限制总时长，但连接停滞时会报错。
///
/// `https_only` 同时约束重定向的目标。
pub fn download_client(
    tls: &Arc<ClientConfig>,
    https_only: bool,
) -> Result<reqwest::Client, reqwest::Error> {
    builder(tls)
        .https_only(https_only)
        .read_timeout(Duration::from_secs(30))
        .build()
}

fn builder(tls: &Arc<ClientConfig>) -> ClientBuilder {
    reqwest::Client::builder()
        .tls_backend_preconfigured(ClientConfig::clone(tls))
        .no_proxy()
        .user_agent("Mozilla/5.0")
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(5))
}
