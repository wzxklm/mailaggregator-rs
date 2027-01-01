//! 检查和下载应用更新。安装由上层完成，各平台的方式不同。
//!
//! 每个版本在 GitHub 上附带 `latest.json`，由 `scripts/update-manifest.sh` 生成。
//! 它本身没有签名，内容不可信：桌面安装包另有签名，APK 由系统核对证书。

use std::time::Duration;

use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
    Engine, EngineError,
    http::{BodyError, read_body},
};

/// 只能在编译时改变，供 `scripts/update-test.sh` 指向本地服务器。
const REPOSITORY: &str = match option_env!("MA_UPDATE_REPOSITORY") {
    Some(address) => address,
    None => "https://github.com/wzxklm/mailaggregator-rs",
};
/// 是否为更新测试而编译，此时更新来自 `MA_UPDATE_REPOSITORY`。
pub const UPDATE_TEST_BUILD: bool = option_env!("MA_UPDATE_REPOSITORY").is_some();

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MANIFEST: usize = 256 * 1024;
const MAX_PACKAGE: usize = 512 * 1024 * 1024;

/// 一个比当前更新的版本。
#[derive(Clone, Debug)]
pub struct Update {
    pub version: String,
    /// 完整的 `latest.json`，由桌面端的更新插件从中选择安装包。
    pub manifest: serde_json::Value,
    /// Android 安装包。桌面端不使用。
    pub android: Option<AndroidPackage>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AndroidPackage {
    pub url: Url,
    pub sha256: String,
    pub size: u64,
}

impl AndroidPackage {
    /// 确认下载完整。是否由本人发布由系统核对签名证书。
    pub fn verify(&self, data: &[u8]) -> Result<(), EngineError> {
        let digest: String = Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let intact =
            data.len() as u64 == self.size && digest.eq_ignore_ascii_case(self.sha256.trim());
        intact
            .then_some(())
            .ok_or_else(|| EngineError::UpdatePackage("size or sha256 does not match".into()))
    }
}

/// 最新版本的发布页，应用内无法更新时由用户自行下载。
pub fn release_page() -> String {
    format!("{REPOSITORY}/releases/latest")
}

impl Engine {
    /// 查询是否有比 `current` 更新的版本。总是直连，不使用账号的代理。
    ///
    /// 只有确实取得了清单才会返回 `None`，其余情况都是错误。
    pub async fn check_update(&self, current: &str) -> Result<Option<Update>, EngineError> {
        let found = self.update_source()?.check(current).await;
        if let Err(err) = &found {
            tracing::warn!(error = %err.describe(), "检查更新失败");
        }
        found
    }

    /// 下载安装包。`progress` 的参数依次为已下载和总字节数。
    pub async fn download_update(
        &self,
        url: &Url,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, EngineError> {
        let data = self.update_source()?.download(url, progress).await;
        if let Err(err) = &data {
            tracing::warn!(error = %err.describe(), "下载更新失败");
        }
        data
    }

    fn update_source(&self) -> Result<Source, EngineError> {
        Source::new(&self.shared().tls, REPOSITORY)
    }
}

struct Source {
    client: reqwest::Client,
    repository: String,
}

impl Source {
    fn new(
        tls: &std::sync::Arc<rustls::ClientConfig>,
        repository: &str,
    ) -> Result<Self, EngineError> {
        let https_only = repository.starts_with("https://");
        Ok(Self {
            client: ma_net::download_client(tls, https_only).map_err(EngineError::Http)?,
            repository: repository.to_owned(),
        })
    }

    async fn check(&self, current: &str) -> Result<Option<Update>, EngineError> {
        let address = format!("{}/releases/latest/download/latest.json", self.repository);
        let request = self.client.get(address).timeout(CHECK_TIMEOUT);
        let response = success(request.send().await.map_err(network)?)?;
        let body = read_body(response, MAX_MANIFEST, |_| ())
            .await
            .map_err(|err| body_error(err, "manifest is too large"))?;
        self.parse(&body, current)
    }

    fn parse(&self, body: &[u8], current: &str) -> Result<Option<Update>, EngineError> {
        #[derive(Deserialize)]
        struct Manifest {
            version: Version,
            android: Option<AndroidPackage>,
        }
        let invalid = |err: serde_json::Error| EngineError::UpdateResponse(err.to_string());
        let current = Version::parse(current)
            .map_err(|err| EngineError::UpdateResponse(format!("current version: {err}")))?;
        let manifest: serde_json::Value = serde_json::from_slice(body).map_err(invalid)?;
        let Manifest { version, android } = Manifest::deserialize(&manifest).map_err(invalid)?;
        if version <= current {
            return Ok(None);
        }
        Ok(Some(Update {
            version: version.to_string(),
            manifest,
            android,
        }))
    }

    async fn download(
        &self,
        url: &Url,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, EngineError> {
        // 解析后的地址不含 `..`，可以直接比较前缀。
        let prefix = format!("{}/releases/download/", self.repository);
        if !url.as_str().starts_with(&prefix) {
            return Err(EngineError::UpdateResponse(
                "package is not from the release page".into(),
            ));
        }
        let response = success(self.client.get(url.clone()).send().await.map_err(network)?)?;
        let total = response.content_length();
        let data = read_body(response, MAX_PACKAGE, |received| progress(received, total))
            .await
            .map_err(|err| body_error(err, "package is too large"))?;
        if total.is_some_and(|total| total != data.len() as u64) {
            return Err(EngineError::UpdatePackage("incomplete download".into()));
        }
        Ok(data)
    }
}

fn success(response: reqwest::Response) -> Result<reqwest::Response, EngineError> {
    let status = response.status();
    if status.as_u16() == 200 {
        Ok(response)
    } else {
        Err(EngineError::UpdateStatus(status.as_u16()))
    }
}

/// 重定向后的地址含有临时凭据，不能出现在错误说明里。
fn network(err: reqwest::Error) -> EngineError {
    EngineError::UpdateNetwork(err.without_url())
}

fn body_error(err: BodyError, too_large: &str) -> EngineError {
    match err {
        BodyError::Network(err) => network(err),
        BodyError::TooLarge => EngineError::UpdateResponse(too_large.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use rustls::{RootCertStore, ServerConfig, pki_types::PrivateKeyDer};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    use tokio_rustls::TlsAcceptor;

    use super::*;

    const MANIFEST: &str = "/repo/releases/latest/download/latest.json";

    /// 按路径返回固定内容的 HTTPS 服务器。内容是完整的响应，可以故意不合规范。
    async fn serve(make: impl FnOnce(u16) -> Vec<(&'static str, String)>) -> Source {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = cert.cert.der().clone();
        let key = PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(der).unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes: Arc<HashMap<_, _>> = Arc::new(make(port).into_iter().collect());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (acceptor, routes) = (acceptor.clone(), routes.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut tls = BufReader::new(tls);
                    let mut first = String::new();
                    tls.read_line(&mut first).await.unwrap();
                    let mut line = String::new();
                    while tls.read_line(&mut line).await.unwrap() > 2 {
                        line.clear();
                    }
                    let path = first.split(' ').nth(1).unwrap();
                    let missing = reply("404 Not Found", "");
                    let text = routes.get(path).unwrap_or(&missing);
                    let _ = tls.write_all(text.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        let tls = ma_net::client_config_with_roots(roots).unwrap();
        Source::new(&tls, &format!("https://localhost:{port}/repo")).unwrap()
    }

    fn reply(status: &str, body: &str) -> String {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")
    }

    async fn check(response: String) -> Result<Option<Update>, EngineError> {
        serve(|_| vec![(MANIFEST, response)])
            .await
            .check("0.3.0")
            .await
    }

    #[tokio::test]
    async fn only_newer_versions_are_offered() {
        for (version, newer) in [
            ("0.3.1", true),
            ("0.10.0", true),
            ("1.0.0", true),
            ("0.3.0", false),
            ("0.2.9", false),
            ("0.3.0-rc.1", false),
        ] {
            let body = format!(r#"{{"version":"{version}","platforms":{{}}}}"#);
            let found = check(reply("200 OK", &body)).await.unwrap();
            assert_eq!(found.is_some(), newer, "{version}");
        }
    }

    /// 任何异常都不能当成“已是最新”。
    #[tokio::test]
    async fn problems_are_never_reported_as_up_to_date() {
        let cut = "HTTP/1.1 200 OK\r\ncontent-length: 500\r\n\r\n{\"version\":\"0.3.0\"}";
        let huge = format!(
            r#"{{"version":"0.3.0","x":"{}"}}"#,
            "a".repeat(MAX_MANIFEST)
        );
        for (response, code) in [
            (reply("404 Not Found", ""), "update_status"),
            (reply("500 Oops", ""), "update_status"),
            (reply("204 No Content", ""), "update_status"),
            (cut.to_owned(), "update_network"),
            (reply("200 OK", &huge), "update_response"),
            (reply("200 OK", ""), "update_response"),
            (reply("200 OK", "<html>"), "update_response"),
            (reply("200 OK", "{}"), "update_response"),
            (reply("200 OK", r#"{"version":"new"}"#), "update_response"),
        ] {
            let err = check(response).await.unwrap_err();
            assert_eq!(err.code(), code, "{err:?}");
        }
    }

    #[tokio::test]
    async fn follows_redirects_but_never_to_plain_http() {
        let body = r#"{"version":"0.4.0"}"#;
        let to = |address: String| {
            format!(
                "HTTP/1.1 302 Found\r\nlocation: {address}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            )
        };
        let source = serve(|port| {
            vec![
                (MANIFEST, to(format!("https://localhost:{port}/real"))),
                ("/real", reply("200 OK", body)),
            ]
        })
        .await;
        assert_eq!(
            source.check("0.3.0").await.unwrap().unwrap().version,
            "0.4.0"
        );

        let source =
            serve(|port| vec![(MANIFEST, to(format!("http://localhost:{port}/real")))]).await;
        let err = source.check("0.3.0").await.unwrap_err();
        assert_eq!(err.code(), "update_network");
    }

    #[tokio::test]
    async fn downloads_only_from_this_repository() {
        const FILE: &str = "/repo/releases/download/v0.4.0/app.apk";
        let cut = "HTTP/1.1 200 OK\r\ncontent-length: 500\r\n\r\npart".to_owned();
        let source = serve(|_| {
            vec![
                (FILE, reply("200 OK", "package")),
                ("/repo/releases/download/v0.4.0/cut", cut),
                ("/other", reply("200 OK", "package")),
            ]
        })
        .await;
        let base = Url::parse(&source.repository).unwrap();
        let get = async |path: &str| {
            let mut seen = None;
            let url = base.join(path).unwrap();
            let data = source.download(&url, |now, all| seen = Some((now, all)));
            data.await.map(|data| (data, seen))
        };

        let (data, seen) = get(FILE).await.unwrap();
        assert_eq!(data, b"package");
        assert_eq!(seen, Some((7, Some(7))));

        let cut = get("/repo/releases/download/v0.4.0/cut").await;
        assert_eq!(cut.unwrap_err().code(), "update_network");
        for path in [
            "/other",
            "/repo/releases/download/../../../other",
            "https://example.com/repo/releases/download/v0.4.0/app.apk",
        ] {
            assert_eq!(get(path).await.unwrap_err().code(), "update_response");
        }
    }

    #[test]
    fn android_package_must_match_size_and_digest() {
        let package = |sha256: &str, size| AndroidPackage {
            url: Url::parse("https://example.com/a.apk").unwrap(),
            sha256: sha256.into(),
            size,
        };
        let digest = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert!(package(digest, 3).verify(b"abc").is_ok());
        assert!(package(digest, 4).verify(b"abc").is_err());
        assert!(package(digest, 3).verify(b"abd").is_err());
        assert!(package("", 3).verify(b"abc").is_err());
    }
}
