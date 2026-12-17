//! 对真实 IMAP 服务器的测试。
//!
//! 由 `scripts/mail-servers.sh` 启动服务器并设置环境变量，
//! 变量格式为 `主机:端口:用户:密码`。

use std::time::Duration;

use ma_mail::imap::{Credentials, IdleOutcome, IdleStop, ImapConfig, ImapError, ImapSession};
use ma_net::{Dialer, Endpoint, Security, client_config_with_roots};
use rustls::RootCertStore;

async fn connect(variable: &str, wrong_password: bool) -> Result<ImapSession, ImapError> {
    let value = std::env::var(variable).unwrap_or_else(|_| panic!("需要设置 {variable}"));
    let parts: Vec<&str> = value.split(':').collect();
    let [host, port, user, password] = parts[..] else {
        panic!("{variable} 格式无效");
    };
    let password = if wrong_password { "wrong" } else { password };
    let endpoint = Endpoint {
        host: host.into(),
        port: port.parse().unwrap(),
        security: Security::Plain,
    };
    let credentials = Credentials::Password(password.to_owned().into());
    let dialer = Dialer::new(
        client_config_with_roots(RootCertStore::empty()).unwrap(),
        None,
    );
    ImapSession::connect(&dialer, &ImapConfig::new(endpoint, user, credentials)).await
}

async fn basic_session(variable: &str) {
    let mut session = connect(variable, false).await.unwrap();
    let folders = session.folders().await.unwrap();
    assert!(folders.iter().any(|f| f.path == "INBOX"), "{folders:?}");
    let selected = session.select("INBOX").await.unwrap();
    assert!(selected.uid_validity.is_some());
    assert!(matches!(
        session.select("no-such-folder").await,
        Err(ImapError::Rejected(_))
    ));
    session.select("INBOX").await.unwrap();

    assert!(session.supports_idle());
    let outcome = session
        .idle(Duration::from_millis(300), &IdleStop::default())
        .await
        .unwrap();
    assert_eq!(outcome, IdleOutcome::Expired);
    session.noop().await.unwrap();
    session.logout().await.unwrap();

    match connect(variable, true).await {
        Err(ImapError::AuthRejected(_)) => {}
        Err(err) => panic!("错误密码应判定为登录被拒绝，实际为 {err:?}"),
        Ok(_) => panic!("错误密码不应登录成功"),
    }
}

#[tokio::test]
#[ignore = "需要 GreenMail"]
async fn greenmail() {
    basic_session("MA_TEST_GREENMAIL").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn dovecot() {
    basic_session("MA_TEST_DOVECOT").await;
    let mut session = connect("MA_TEST_DOVECOT", false).await.unwrap();
    assert!(session.supports_condstore());
    let selected = session.select("INBOX").await.unwrap();
    assert!(selected.highest_modseq.is_some());
}
