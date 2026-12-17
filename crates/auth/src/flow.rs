use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    pkce::{Pkce, random_token},
    providers::{ClientConfig, Provider, Redirect},
};

/// 等待用户在浏览器中完成授权的最长时间。
const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_REQUEST: usize = 16 * 1024;

#[derive(Debug, Error)]
pub enum FlowError {
    #[error("无法在本机监听回调端口")]
    Listen(#[source] io::Error),
    #[error("无法生成随机数")]
    Random,
    #[error("授权地址无效")]
    InvalidEndpoint(#[from] url::ParseError),
    #[error("授权超时，请重试")]
    Timeout,
    #[error("授权被拒绝：{0}")]
    Denied(String),
}

/// 浏览器授权流程的入口。
pub struct AuthorizationFlow;

/// 已经开始监听、等待浏览器回调的授权。丢弃该值即取消并释放端口。
pub struct PendingAuthorization {
    /// 需要用系统浏览器打开的地址。
    pub url: Url,
    pub redirect_uri: String,
    pub verifier: Zeroizing<String>,
    state: String,
    path: String,
    listeners: Vec<TcpListener>,
}

pub struct AuthorizationCode(pub Zeroizing<String>);

impl AuthorizationFlow {
    /// 先绑定端口再生成地址，避免端口在打开浏览器前被其他进程抢占。
    pub async fn start(
        provider: &Provider,
        client: &ClientConfig,
        login_hint: Option<&str>,
    ) -> Result<PendingAuthorization, FlowError> {
        let Redirect::Loopback { host, path } = &client.redirect;
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(FlowError::Listen)?;
        let port = v4.local_addr().map_err(FlowError::Listen)?.port();
        let mut listeners = vec![v4];
        // 浏览器可能把 localhost 解析为 ::1，因此尽量同时监听。
        if host == "localhost"
            && let Ok(v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await
        {
            listeners.push(v6);
        }

        let pkce = Pkce::generate().map_err(|_| FlowError::Random)?;
        let state = random_token::<32>().map_err(|_| FlowError::Random)?;
        let redirect_uri = format!("http://{host}:{port}{path}");

        let mut url = Url::parse(&provider.authorization_endpoint)?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("client_id", &client.client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", &provider.scopes.join(" "))
                .append_pair("state", &state)
                .append_pair("code_challenge", &pkce.challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(hint) = login_hint {
                query.append_pair("login_hint", hint);
            }
            for (key, value) in &provider.extra_auth_params {
                query.append_pair(key, value);
            }
        }

        Ok(PendingAuthorization {
            url,
            redirect_uri,
            verifier: pkce.verifier,
            state,
            path: if path.is_empty() { "/" } else { path }.to_owned(),
            listeners,
        })
    }
}

impl PendingAuthorization {
    /// 等待浏览器带回授权码。
    ///
    /// 与本次授权无关的请求（图标、端口扫描、错误的 `state`）只会得到
    /// 错误页，不会中断等待，避免其他网页借此让登录失败。
    pub async fn wait(self) -> Result<AuthorizationCode, FlowError> {
        self.wait_for(AUTHORIZATION_TIMEOUT).await
    }

    async fn wait_for(self, limit: Duration) -> Result<AuthorizationCode, FlowError> {
        let (tx, mut rx) = mpsc::channel(1);
        let mut tasks = tokio::task::JoinSet::new();
        for listener in self.listeners {
            let (tx, state, path) = (tx.clone(), self.state.clone(), self.path.clone());
            tasks.spawn(async move {
                let mut clients = tokio::task::JoinSet::new();
                while let Ok((stream, _)) = listener.accept().await {
                    let (tx, state, path) = (tx.clone(), state.clone(), path.clone());
                    // 浏览器会预先建立空闲连接，逐个处理会被它卡住。
                    clients.spawn(async move {
                        let handled =
                            timeout(Duration::from_secs(10), handle(stream, &state, &path)).await;
                        if let Ok(Some(outcome)) = handled {
                            let _ = tx.send(outcome).await;
                        }
                    });
                }
            });
        }
        drop(tx);
        match timeout(limit, rx.recv()).await {
            Ok(Some(outcome)) => outcome,
            Ok(None) => Err(FlowError::Listen(io::Error::other("监听已停止"))),
            Err(_) => Err(FlowError::Timeout),
        }
    }
}

/// 处理一个连接。返回 `None` 表示该请求与本次授权无关。
async fn handle(
    mut stream: TcpStream,
    state: &str,
    path: &str,
) -> Option<Result<AuthorizationCode, FlowError>> {
    let target = read_target(&mut stream).await?;
    let url = Url::parse("http://localhost").ok()?.join(&target).ok()?;
    let get = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };

    if url.path() != path || get("state").as_deref() != Some(state) {
        respond(&mut stream, "404 Not Found", "Not found", "").await;
        return None;
    }
    if let Some(error) = get("error") {
        let detail = get("error_description").unwrap_or(error);
        respond(
            &mut stream,
            "200 OK",
            "授权未完成 / Authorization failed",
            "请返回应用重试。 You can close this page and try again.",
        )
        .await;
        return Some(Err(FlowError::Denied(detail)));
    }
    let code = get("code").map(Zeroizing::new)?;
    respond(
        &mut stream,
        "200 OK",
        "授权成功 / Signed in",
        "可以关闭此页面并返回应用。 You can close this page.",
    )
    .await;
    Some(Ok(AuthorizationCode(code)))
}

async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() + n > MAX_REQUEST {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let mut parts = text.lines().next()?.split(' ');
    (parts.next() == Some("GET")).then(|| parts.next().map(str::to_owned))?
}

async fn respond(stream: &mut TcpStream, status: &str, title: &str, text: &str) {
    // Android 不允许应用自行从后台回到前台，需要用户点击。
    let back = if cfg!(target_os = "android") {
        "<p><a href=\"mailaggregator://open\">返回应用 / Return to the app</a>"
    } else {
        ""
    };
    // 页面内容全部为固定文本，不回显请求参数。
    let body = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <title>{title}</title><body style=\"font:16px system-ui;margin:15vh auto;max-width:30em;\
         text-align:center\"><h1 style=\"font-size:1.4em\">{title}</h1><p>{text}</p>{back}"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::providers::{Platform, Providers};

    async fn start(id: &str) -> (PendingAuthorization, HashMap<String, String>) {
        let providers = Providers::built_in().unwrap();
        let provider = providers.by_id(id).unwrap();
        let client = provider.client(Platform::Desktop).unwrap();
        let pending = AuthorizationFlow::start(provider, client, Some("me@example.com"))
            .await
            .unwrap();
        let query = pending.url.query_pairs().into_owned().collect();
        (pending, query)
    }

    async fn request(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let text = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        stream.write_all(text.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    fn port(pending: &PendingAuthorization) -> u16 {
        pending.listeners[0].local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn authorization_url_has_required_parameters() {
        let (pending, query) = start("google").await;
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["login_hint"], "me@example.com");
        assert_eq!(query["access_type"], "offline");
        assert_eq!(query["prompt"], "consent");
        assert_eq!(query["redirect_uri"], pending.redirect_uri);
        assert_eq!(
            query["redirect_uri"],
            format!("http://127.0.0.1:{}", port(&pending))
        );
        assert_eq!(
            query["code_challenge"],
            crate::pkce::challenge_for(&pending.verifier)
        );

        let (pending, query) = start("microsoft").await;
        let expected = format!("http://localhost:{}/", port(&pending));
        assert_eq!(query["redirect_uri"], expected);
        let (pending, query) = start("fastmail").await;
        let expected = format!("http://127.0.0.1:{}/fastmail", port(&pending));
        assert_eq!(query["redirect_uri"], expected);
    }

    #[tokio::test]
    async fn unrelated_requests_do_not_abort_the_flow() {
        let (pending, query) = start("google").await;
        let port = port(&pending);
        let state = query["state"].clone();
        let idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let wait = tokio::spawn(pending.wait());

        assert!(request(port, "/favicon.ico").await.contains("404"));
        let forged = request(port, "/?state=wrong&code=evil").await;
        assert!(forged.contains("404"));
        let forged = request(port, "/?state=wrong&error=access_denied").await;
        assert!(forged.contains("404"));

        let ok = request(port, &format!("/?state={state}&code=a%2Fb")).await;
        assert!(ok.starts_with("HTTP/1.1 200"));
        assert_eq!(*wait.await.unwrap().unwrap().0, "a/b");
        drop(idle);
    }

    #[tokio::test]
    async fn denial_is_reported_without_reflecting_input() {
        let (pending, query) = start("microsoft").await;
        let port = port(&pending);
        let state = query["state"].clone();
        let wait = tokio::spawn(pending.wait());
        let target = format!("/?state={state}&error=access_denied&error_description=%3Cb%3Ex");
        let page = request(port, &target).await;
        assert!(!page.contains("<b>x"));
        match wait.await.unwrap() {
            Err(FlowError::Denied(text)) => assert_eq!(text, "<b>x"),
            _ => panic!("应当返回拒绝"),
        }
    }

    #[tokio::test]
    async fn times_out_and_releases_port() {
        let (pending, _) = start("google").await;
        let port = port(&pending);
        let result = pending.wait_for(Duration::from_millis(50)).await;
        assert!(matches!(result, Err(FlowError::Timeout)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }
}
