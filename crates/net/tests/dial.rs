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
async fn socks_proxy() -> (u16, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut head = [0u8; 2];
        client.read_exact(&mut head).await.unwrap();
        let mut methods = vec![0u8; head[1] as usize];
        client.read_exact(&mut methods).await.unwrap();
        client.write_all(&[5, 0]).await.unwrap();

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
    let (port, seen) = socks_proxy().await;
    let proxy = Socks5Proxy {
        host: "127.0.0.1".into(),
        port,
    };
    let dialer = Dialer::new(client_config_with_roots(server.roots).unwrap(), Some(proxy));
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
