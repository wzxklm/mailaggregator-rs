//! 用脚本化的假服务器验证异常情况，重点是不能把故障当成空结果。

use std::{sync::Arc, time::Duration};

use ma_mail::imap::{
    Credentials, Flag, FolderRole, IdleOutcome, IdleStop, ImapConfig, ImapError, ImapSession,
    Removal,
};
use ma_net::{Dialer, Endpoint, Security, client_config_with_roots};
use rustls::{RootCertStore, ServerConfig, pki_types::PrivateKeyDer};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};
use tokio_rustls::TlsAcceptor;

const LOGIN_CAPS: &str = "IMAP4rev1 IDLE";

enum Step {
    /// 期望收到以此内容开头的命令（不含标签），回复中的 `{tag}` 会被替换。
    Expect(&'static str, &'static str),
    /// 读取一行不带标签的内容，再回复。
    Answer(&'static str),
    /// 主动发送。
    Send(&'static str),
    /// 保持连接但不回应。
    Hang,
}
use Step::{Answer, Expect, Hang, Send as Push};

/// 启动假服务器，返回端口和收到的全部命令。
async fn serve(greeting: String, steps: Vec<Step>) -> (u16, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut seen = Vec::new();
        let mut tag = String::new();
        write.write_all(greeting.as_bytes()).await.unwrap();
        for step in steps {
            match step {
                Expect(prefix, reply) => {
                    let line = lines.next_line().await.unwrap().expect("客户端提前断开");
                    let command = if prefix == "DONE" {
                        line
                    } else {
                        let (t, rest) = line.split_once(' ').unwrap();
                        tag = t.to_owned();
                        rest.to_owned()
                    };
                    assert!(command.starts_with(prefix), "期望 {prefix}，收到 {command}");
                    seen.push(command);
                    let reply = reply.replace("{tag}", &tag);
                    write.write_all(reply.as_bytes()).await.unwrap();
                }
                Answer(reply) => {
                    lines.next_line().await.unwrap().expect("客户端提前断开");
                    let reply = reply.replace("{tag}", &tag);
                    write.write_all(reply.as_bytes()).await.unwrap();
                }
                Push(text) => write.write_all(text.as_bytes()).await.unwrap(),
                Hang => {
                    let _ = lines.next_line().await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        }
        seen
    });
    (port, task)
}

fn greeting(caps: &str) -> String {
    format!("* OK [CAPABILITY {caps}] ready\r\n")
}

async fn connect_as(
    port: u16,
    security: Security,
    credentials: Credentials,
) -> Result<ImapSession, ImapError> {
    let dialer = Dialer::new(
        client_config_with_roots(RootCertStore::empty()).unwrap(),
        None,
    );
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        security,
    };
    let mut config = ImapConfig::new(endpoint, "user@example.com", credentials);
    config.stall_timeout = Duration::from_millis(500);
    ImapSession::connect(&dialer, &config).await
}

async fn connect(port: u16) -> Result<ImapSession, ImapError> {
    let password = Credentials::Password("p\"w".to_owned().into());
    connect_as(port, Security::Plain, password).await
}

fn login() -> Step {
    Expect(
        "LOGIN ",
        "{tag} OK [CAPABILITY IMAP4rev1 IDLE] logged in\r\n",
    )
}

fn failure<T>(result: Result<T, ImapError>) -> ImapError {
    match result {
        Ok(_) => panic!("应当失败"),
        Err(err) => err,
    }
}

#[tokio::test]
async fn listing_decodes_names_and_infers_roles() {
    let listing = "* LIST (\\HasNoChildren) \"/\" INBOX\r\n\
        * LIST (\\Noselect) \"/\" \"[Gmail]\"\r\n\
        * LIST (\\Trash) \"/\" \"[Gmail]/Bin\"\r\n\
        * LIST () \"/\" \"Trash\"\r\n\
        * LIST () \"/\" \"&XfJT0ZAB-\"\r\n\
        {tag} OK done\r\n";
    let (port, _) = serve(
        greeting(LOGIN_CAPS),
        vec![login(), Expect("LIST ", listing)],
    )
    .await;
    let folders = connect(port)
        .await
        .unwrap()
        .folders()
        .await
        .unwrap()
        .folders;
    let roles: Vec<_> = folders.iter().map(|f| (f.path.as_str(), f.role)).collect();
    assert_eq!(
        roles,
        [
            ("INBOX", Some(FolderRole::Inbox)),
            ("[Gmail]", None),
            ("[Gmail]/Bin", Some(FolderRole::Trash)),
            ("Trash", None),
            ("已发送", Some(FolderRole::Sent)),
        ]
    );
    assert!(!folders[1].selectable);
    assert_eq!(folders[2].name, "Bin");
}

#[tokio::test]
async fn disconnect_in_the_middle_of_a_listing_is_an_error() {
    let partial = "* LIST () \"/\" INBOX\r\n* LIST () \"/\" Wo";
    let (port, _) = serve(
        greeting(LOGIN_CAPS),
        vec![login(), Expect("LIST ", partial)],
    )
    .await;
    let mut session = connect(port).await.unwrap();
    let err = failure(session.folders().await);
    assert!(matches!(err, ImapError::Disconnected(_)), "{err:?}");
    assert!(err.is_transient());
    assert!(!session.is_usable());
    assert!(matches!(
        failure(session.folders().await),
        ImapError::Disconnected(None)
    ));
}

#[tokio::test]
async fn rejected_command_is_an_error_but_keeps_the_connection() {
    let steps = vec![
        login(),
        Expect("SELECT ", "{tag} NO no such mailbox\r\n"),
        Expect(
            "SELECT INBOX",
            "* 3 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 12] ok\r\n{tag} OK done\r\n",
        ),
    ];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    assert!(matches!(
        failure(session.select("missing").await),
        ImapError::Rejected(_)
    ));
    let selected = session.select("INBOX").await.unwrap();
    assert_eq!(selected.exists, 3);
    assert_eq!(selected.uid_validity, Some(7));
    assert_eq!(selected.uid_next, Some(12));
}

#[tokio::test]
async fn silent_server_times_out_and_connection_is_discarded() {
    let (port, _) = serve(greeting(LOGIN_CAPS), vec![login(), Hang]).await;
    let mut session = connect(port).await.unwrap();
    assert!(matches!(
        failure(session.folders().await),
        ImapError::Timeout
    ));
    assert!(!session.is_usable());
}

#[tokio::test]
async fn cancelled_command_makes_the_connection_unusable() {
    let (port, _) = serve(greeting(LOGIN_CAPS), vec![login(), Hang]).await;
    let mut session = connect(port).await.unwrap();
    let cancelled = tokio::time::timeout(Duration::from_millis(50), session.folders()).await;
    assert!(cancelled.is_err());
    assert!(!session.is_usable(), "残留响应可能被当成下一条命令的结果");
}

#[tokio::test]
async fn wrong_password_differs_from_busy_server() {
    let rejected = Expect("LOGIN ", "{tag} NO [AUTHENTICATIONFAILED] bad password\r\n");
    let (port, _) = serve(greeting(LOGIN_CAPS), vec![rejected]).await;
    let err = failure(connect(port).await);
    assert!(matches!(err, ImapError::AuthRejected(_)), "{err:?}");
    assert!(!err.is_transient());

    let busy = Expect("LOGIN ", "{tag} NO [UNAVAILABLE] try later\r\n");
    let (port, _) = serve(greeting(LOGIN_CAPS), vec![busy]).await;
    let err = failure(connect(port).await);
    assert!(err.is_transient(), "{err:?}");
}

#[tokio::test]
async fn rejected_oauth_token_is_reported_as_auth_failure() {
    let steps = vec![
        // {"status":"400"}
        Expect("AUTHENTICATE XOAUTH2 ", "+ eyJzdGF0dXMiOiI0MDAifQ==\r\n"),
        // 客户端必须先回应质询，服务器才会给出最终结果。
        Answer("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n"),
    ];
    let (port, _) = serve(greeting("IMAP4rev1 SASL-IR AUTH=XOAUTH2"), steps).await;
    let token = Credentials::Token("expired".to_owned().into());
    let err = failure(connect_as(port, Security::Plain, token).await);
    assert!(matches!(err, ImapError::AuthRejected(_)), "{err:?}");
}

#[tokio::test]
async fn missing_starttls_never_falls_back_to_plaintext() {
    let steps = vec![Expect("STARTTLS", "{tag} BAD unknown command\r\n")];
    let (port, seen) = serve(greeting(LOGIN_CAPS), steps).await;
    let password = Credentials::Password("secret".to_owned().into());
    let err = failure(connect_as(port, Security::StartTls, password).await);
    assert!(matches!(err, ImapError::Rejected(_)), "{err:?}");
    let seen = seen.await.unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!seen.iter().any(|line| line.contains("secret")));
}

#[tokio::test]
async fn login_disabled_is_respected() {
    let (port, _) = serve(greeting("IMAP4rev1 LOGINDISABLED"), vec![Hang]).await;
    assert!(matches!(
        failure(connect(port).await),
        ImapError::NoAuthMechanism
    ));
}

#[tokio::test]
async fn idle_reports_change_stop_and_expiry() {
    let steps = vec![
        login(),
        Expect("IDLE", "+ idling\r\n"),
        Push("* OK Still here\r\n"),
        Push("* 4 EXISTS\r\n"),
        Expect("DONE", "{tag} OK done\r\n"),
        Expect("IDLE", "+ idling\r\n"),
        Expect("DONE", "{tag} OK done\r\n"),
        Expect("IDLE", "+ idling\r\n"),
        Expect("DONE", "{tag} OK done\r\n"),
        Expect("NOOP", "{tag} OK done\r\n"),
    ];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    assert!(session.supports_idle());
    let stop = IdleStop::default();
    let long = Duration::from_secs(60);
    assert_eq!(
        session.idle(long, &stop).await.unwrap(),
        IdleOutcome::Changed
    );
    let stopper = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        stopper.stop();
    });
    assert_eq!(
        session.idle(long, &stop).await.unwrap(),
        IdleOutcome::Stopped
    );
    let short = Duration::from_millis(50);
    assert_eq!(
        session.idle(short, &stop).await.unwrap(),
        IdleOutcome::Expired
    );
    session.noop().await.expect("IDLE 结束后连接应可继续使用");
}

#[tokio::test]
async fn idle_detects_closed_connection() {
    let steps = vec![login(), Expect("IDLE", "+ idling\r\n")];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    let result = session
        .idle(Duration::from_secs(60), &IdleStop::default())
        .await;
    assert!(matches!(failure(result), ImapError::Disconnected(_)));
    assert!(!session.is_usable());
}

#[tokio::test]
async fn starttls_upgrades_before_sending_credentials() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let der = cert.cert.der().clone();
    let key = PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(der).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket
            .write_all(greeting("IMAP4rev1 STARTTLS LOGINDISABLED").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        BufReader::new(&mut socket)
            .read_line(&mut line)
            .await
            .unwrap();
        let tag = line.split(' ').next().unwrap();
        assert!(line.contains("STARTTLS"), "{line}");
        let reply = format!("{tag} OK begin\r\n");
        socket.write_all(reply.as_bytes()).await.unwrap();

        let stream = TlsAcceptor::from(Arc::new(tls))
            .accept(socket)
            .await
            .unwrap();
        let mut stream = BufReader::new(stream);
        for (command, reply) in [
            ("CAPABILITY", "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n"),
            ("AUTHENTICATE PLAIN", "+ \r\n"),
        ] {
            line.clear();
            stream.read_line(&mut line).await.unwrap();
            let tag = line.split(' ').next().unwrap();
            assert!(line.contains(command), "{line}");
            stream.write_all(reply.as_bytes()).await.unwrap();
            if command.starts_with("AUTH") {
                let tag = tag.to_owned();
                line.clear();
                stream.read_line(&mut line).await.unwrap();
                let reply = format!("{tag} OK [CAPABILITY IMAP4rev1 IDLE] hi\r\n");
                stream.write_all(reply.as_bytes()).await.unwrap();
                return;
            }
            let reply = format!("{tag} OK done\r\n");
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });

    let dialer = Dialer::new(client_config_with_roots(roots).unwrap(), None);
    let endpoint = Endpoint {
        host: "localhost".into(),
        port,
        security: Security::StartTls,
    };
    let password = Credentials::Password("secret".to_owned().into());
    let session = ImapSession::connect(&dialer, &ImapConfig::new(endpoint, "user", password))
        .await
        .unwrap();
    assert!(session.supports_idle());
    server.await.unwrap();
}

#[tokio::test]
async fn unconnected_outlook_mailbox_does_not_ask_for_login_again() {
    let steps = vec![
        Expect(
            "AUTHENTICATE XOAUTH2 ",
            "{tag} OK AUTHENTICATE completed.\r\n",
        ),
        Expect(
            "CAPABILITY",
            "{tag} BAD User is authenticated but not connected.\r\n",
        ),
    ];
    let (port, _) = serve(greeting("IMAP4rev1 SASL-IR AUTH=XOAUTH2"), steps).await;
    let token = Credentials::Token("valid".to_owned().into());
    let err = failure(connect_as(port, Security::Plain, token).await);
    assert!(matches!(err, ImapError::MailboxUnavailable(_)), "{err:?}");
    assert!(err.is_transient());
}

#[tokio::test]
async fn empty_search_for_a_nonempty_folder_is_an_error() {
    let steps = vec![
        login(),
        Expect("UID SEARCH UID 5:*", "* SEARCH\r\n{tag} OK done\r\n"),
        Expect("UID SEARCH ALL", "* SEARCH\r\n{tag} OK done\r\n"),
        // 不遵守规则、但能查询全部的服务器。
        Expect("UID SEARCH UID 5:*", "* SEARCH\r\n{tag} OK done\r\n"),
        Expect("UID SEARCH ALL", "* SEARCH 2 3\r\n{tag} OK done\r\n"),
        // 文件夹确实为空。
        Expect("UID SEARCH UID 5:*", "* SEARCH\r\n{tag} OK done\r\n"),
    ];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    assert!(matches!(
        session.uids_from(5, 10).await,
        Err(ImapError::Incomplete)
    ));
    assert!(session.uids_from(5, 10).await.unwrap().is_empty());
    assert!(session.uids_from(5, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn permanent_delete_spares_other_marked_mail() {
    let steps = vec![
        login(),
        Expect("UID STORE 4 +FLAGS", "{tag} OK done\r\n"),
        Expect("UID SEARCH DELETED", "* SEARCH 2 4\r\n{tag} OK done\r\n"),
        // 没有其他已标记的邮件时才可以整体清除。
        Expect("UID STORE 4 +FLAGS", "{tag} OK done\r\n"),
        Expect("UID SEARCH DELETED", "* SEARCH 4\r\n{tag} OK done\r\n"),
        Expect("EXPUNGE", "* 1 EXPUNGE\r\n{tag} OK done\r\n"),
    ];
    let (port, seen) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    assert_eq!(
        session.delete_permanently(&[4]).await.unwrap(),
        Removal::MarkedOnly
    );
    assert_eq!(
        session.delete_permanently(&[4]).await.unwrap(),
        Removal::Expunged
    );
    seen.await.unwrap();
}

#[tokio::test]
async fn failed_copy_never_deletes_the_original() {
    let steps = vec![
        login(),
        Expect("UID COPY 4 ", "{tag} NO [OVERQUOTA] full\r\n"),
        Expect("UID STORE 4 +FLAGS", "{tag} OK done\r\n"),
    ];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    assert!(matches!(
        session.move_to(&[4], "Trash").await,
        Err(ImapError::Rejected(_))
    ));
    // 下一条命令就是 STORE，说明移动失败后没有发送删除。
    session.set_flag(&[4], Flag::Seen, true).await.unwrap();
}

#[tokio::test]
async fn malformed_structure_does_not_hide_the_message() {
    let header = "Subject: hi\r\nFrom: a@example.com\r\n\r\n";
    let good = format!(
        "* 1 FETCH (UID 7 FLAGS (\\Seen) INTERNALDATE \"1-Dec-2026 10:00:00 +0800\" \
         RFC822.SIZE 10 BODY[HEADER.FIELDS (SUBJECT FROM)] {{{}}}\r\n{header} \
         BODYSTRUCTURE (garbage((\"x\")))\r\n{{tag}} OK done\r\n",
        header.len()
    );
    let again = format!(
        "* 1 FETCH (UID 7 FLAGS (\\Seen) BODY[HEADER.FIELDS (SUBJECT FROM)] \
         {{{}}}\r\n{header})\r\n{{tag}} OK done\r\n",
        header.len()
    );
    let steps = vec![
        login(),
        Expect("UID FETCH 7 ", Box::leak(good.into_boxed_str())),
        Expect("UID FETCH 7 ", Box::leak(again.into_boxed_str())),
    ];
    let (port, _) = serve(greeting(LOGIN_CAPS), steps).await;
    let mut session = connect(port).await.unwrap();
    let summaries = session.summaries(&[7]).await.unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].headers.subject, "hi");
    assert!(summaries[0].flags.seen);
    assert!(summaries[0].structure.is_none());
}
