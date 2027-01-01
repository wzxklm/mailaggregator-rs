use std::{sync::Arc, time::Duration};

use ma_net::{DialError, Dialer, Endpoint, Security, Socks5Proxy, client_config_with_roots};
use rustls::{RootCertStore, ServerConfig, pki_types::PrivateKeyDer};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

struct TlsServer {
    port: u16,
    roots: RootCertStore,
}

async fn tls_server() -> TlsServer {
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

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let _ = tls.write_all(b"hello").await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    TlsServer { port, roots }
}

/// 极简 SOCKS5 代理：记录请求的目标域名，再转发到本机端口。
///
/// 指定 `login` 时只接受用户名和密码认证，与常见的收费代理相同。
async fn socks_proxy(
    login: Option<(&'static str, &'static str)>,
) -> (u16, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut head = [0u8; 2];
        client.read_exact(&mut head).await.unwrap();
        let mut methods = vec![0u8; head[1] as usize];
        client.read_exact(&mut methods).await.unwrap();
        if let Some((username, password)) = login {
            if !methods.contains(&2) {
                client.write_all(&[5, 0xff]).await.unwrap();
                return;
            }
            client.write_all(&[5, 2]).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), 1);
            let mut fields = Vec::new();
            for _ in 0..2 {
                let len = client.read_u8().await.unwrap() as usize;
                let mut field = vec![0u8; len];
                client.read_exact(&mut field).await.unwrap();
                fields.push(String::from_utf8(field).unwrap());
            }
            let accepted = fields == [username, password];
            client.write_all(&[1, u8::from(!accepted)]).await.unwrap();
            if !accepted {
                return;
            }
        } else {
            client.write_all(&[5, 0]).await.unwrap();
        }

        let mut request = [0u8; 4];
        client.read_exact(&mut request).await.unwrap();
        assert_eq!(request[3], 3, "必须把域名交给代理解析");
        let len = client.read_u8().await.unwrap() as usize;
        let mut host = vec![0u8; len];
        client.read_exact(&mut host).await.unwrap();
        let target = client.read_u16().await.unwrap();
        tx.send(String::from_utf8(host).unwrap()).unwrap();

        let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", target))
            .await
            .unwrap();
        client
            .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    });
    (port, rx)
}

fn proxy(port: u16, login: Option<(&str, &str)>) -> Socks5Proxy {
    Socks5Proxy {
        host: "127.0.0.1".into(),
        port,
        username: login.map(|(username, _)| username.to_owned()),
        password: login.map(|(_, password)| password.to_owned().into()),
    }
}

fn endpoint(port: u16, security: Security) -> Endpoint {
    Endpoint {
        host: "localhost".into(),
        port,
        security,
    }
}

#[tokio::test]
async fn implicit_tls_with_trusted_certificate() {
    let server = tls_server().await;
    let dialer = Dialer::new(client_config_with_roots(server.roots).unwrap(), None);
    let mut stream = dialer
        .connect(&endpoint(server.port, Security::Tls))
        .await
        .unwrap();
    assert!(stream.is_tls());
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    assert_eq!(text, "hello");
}

#[tokio::test]
async fn untrusted_certificate_is_rejected() {
    let server = tls_server().await;
    let other = tls_server().await;
    let dialer = Dialer::new(client_config_with_roots(other.roots).unwrap(), None);
    let err = dialer
        .connect(&endpoint(server.port, Security::Tls))
        .await
        .unwrap_err();
    assert!(matches!(err, DialError::Tls { .. }), "{err:?}");
}

#[tokio::test]
async fn plain_connection_upgrades_and_second_upgrade_fails() {
    let server = tls_server().await;
    let dialer = Dialer::new(client_config_with_roots(server.roots).unwrap(), None);
    let plain = dialer
        .connect(&endpoint(server.port, Security::StartTls))
        .await
        .unwrap();
    assert!(!plain.is_tls());
    let tls = dialer.upgrade("localhost", plain).await.unwrap();
    assert!(tls.is_tls());
    let err = dialer.upgrade("localhost", tls).await.unwrap_err();
    assert!(matches!(err, DialError::AlreadyTls));
}

#[tokio::test]
async fn proxy_receives_host_name_and_carries_tls() {
    let server = tls_server().await;
    let (port, seen) = socks_proxy(None).await;
    let dialer = Dialer::new(
        client_config_with_roots(server.roots).unwrap(),
        Some(proxy(port, None)),
    );
    let mut stream = dialer
        .connect(&endpoint(server.port, Security::Tls))
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    assert_eq!(text, "hello");
    assert_eq!(seen.await.unwrap(), "localhost");
}

#[tokio::test]
async fn silent_server_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let dialer = Dialer::new(
        client_config_with_roots(RootCertStore::empty()).unwrap(),
        None,
    )
    .with_connect_timeout(Duration::from_millis(200));
    let err = dialer
        .connect(&endpoint(port, Security::Tls))
        .await
        .unwrap_err();
    assert!(matches!(err, DialError::Timeout { .. }), "{err:?}");
    drop(listener);
}

/// 含有在网址中需要转义的字符。
const LOGIN: (&str, &str) = ("user-国家", "p@ss:w/rd%20#?");

#[tokio::test]
async fn logs_in_to_the_proxy() {
    let server = tls_server().await;
    let (port, seen) = socks_proxy(Some(LOGIN)).await;
    let dialer = Dialer::new(
        client_config_with_roots(server.roots).unwrap(),
        Some(proxy(port, Some(LOGIN))),
    );
    let mut stream = dialer
        .connect(&endpoint(server.port, Security::Tls))
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    assert_eq!(text, "hello");
    assert_eq!(seen.await.unwrap(), "localhost");
}

#[tokio::test]
async fn rejected_proxy_login_is_reported_without_the_password() {
    for login in [None, Some((LOGIN.0, "wrong-secret")), Some((LOGIN.0, ""))] {
        let (port, _seen) = socks_proxy(Some(LOGIN)).await;
        let proxy = proxy(port, login);
        assert!(!format!("{proxy:?}").contains("secret"));
        assert!(!format!("{proxy:?}").contains(LOGIN.0));
        let dialer = Dialer::new(
            client_config_with_roots(RootCertStore::empty()).unwrap(),
            Some(proxy),
        );
        let err = dialer
            .connect(&endpoint(1, Security::Tls))
            .await
            .unwrap_err();
        assert!(matches!(err, DialError::ProxyAuth(_)), "{login:?} {err:?}");
        assert!(!format!("{err:?}").contains("secret"));
    }
}

#[tokio::test]
async fn http_client_logs_in_to_the_proxy() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let mut request = [0u8; 1024];
            let _ = tcp.read(&mut request).await;
            let _ = tcp
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await;
        }
    });
    let tls = client_config_with_roots(RootCertStore::empty()).unwrap();
    let url = format!("http://mail.example:{target}/");

    let (port, seen) = socks_proxy(Some(LOGIN)).await;
    let client = ma_net::http_client(&tls, Some(&proxy(port, Some(LOGIN)))).unwrap();
    let body = client.get(&url).send().await.unwrap().text().await.unwrap();
    assert_eq!(body, "ok");
    assert_eq!(seen.await.unwrap(), "mail.example");

    let (port, _seen) = socks_proxy(Some(LOGIN)).await;
    let wrong = proxy(port, Some((LOGIN.0, "wrong-secret")));
    let client = ma_net::http_client(&tls, Some(&wrong)).unwrap();
    let err = client.get(&url).send().await.unwrap_err();
    assert!(!format!("{err:?}").contains("secret"), "{err:?}");
}

#[test]
fn saved_password_is_never_serialized() {
    let text = serde_json::to_string(&proxy(1080, Some(LOGIN))).unwrap();
    assert!(text.contains(LOGIN.0));
    assert!(
        !text.contains("password") && !text.contains(LOGIN.1),
        "{text}"
    );
    // 0.2.0 及更早版本导出的设置没有用户名。
    let old: Socks5Proxy = serde_json::from_str(r#"{"host":"h","port":1}"#).unwrap();
    assert_eq!((old.username, old.password), (None, None));
}

/// 对不要求登录的代理填写了密码时，HTTP 也必须可用，与邮件连接一致。
#[tokio::test]
async fn negotiation_matches_what_the_proxy_accepts() {
    let (port, _seen) = socks_proxy(None).await;
    let open = proxy(port, Some(LOGIN)).negotiate().await.unwrap();
    assert_eq!((open.username, open.password), (None, None));

    let (port, _seen) = socks_proxy(Some(LOGIN)).await;
    let full = proxy(port, Some(LOGIN));
    assert!(full.negotiate().await.unwrap() == full);

    for login in [None, Some((LOGIN.0, "wrong")), Some((LOGIN.0, ""))] {
        let (port, _seen) = socks_proxy(Some(LOGIN)).await;
        let err = proxy(port, login).negotiate().await.unwrap_err();
        assert!(matches!(err, DialError::ProxyAuth(_)), "{login:?} {err:?}");
    }

    // 连不上代理不等于登录被拒绝。
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let err = proxy(port, Some(LOGIN)).negotiate().await.unwrap_err();
    assert!(matches!(err, DialError::Proxy(_)), "{err:?}");
}
