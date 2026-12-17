//! 对真实 IMAP 服务器的测试。
//!
//! 由 `scripts/mail-servers.sh` 启动服务器并设置环境变量，
//! 变量格式为 `主机:端口:用户:密码`。

use std::time::Duration;

#[cfg(target_os = "linux")]
use ma_mail::imap::{Flag, Removal};
use ma_mail::{
    Contact,
    compose::{Attachment, Outgoing},
    imap::{Credentials, IdleOutcome, IdleStop, ImapConfig, ImapError, ImapSession},
    mime,
    smtp::{SmtpConfig, SmtpSession},
};
use ma_net::{Dialer, Endpoint, Security, client_config_with_roots};
use rustls::RootCertStore;
use tokio::sync::Mutex;

/// 这些测试共用邮箱。投递新邮件会打断另一个测试的 IDLE，因此依次运行。
static MAILBOX: Mutex<()> = Mutex::const_new(());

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
    let folders = session.folders().await.unwrap().folders;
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
    let _guard = MAILBOX.lock().await;
    basic_session("MA_TEST_GREENMAIL").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn dovecot() {
    let _guard = MAILBOX.lock().await;
    basic_session("MA_TEST_DOVECOT").await;
    let mut session = connect("MA_TEST_DOVECOT", false).await.unwrap();
    assert!(session.supports_condstore());
    let selected = session.select("INBOX").await.unwrap();
    assert!(selected.highest_modseq.is_some());
}

fn sample(subject: &str) -> Outgoing {
    Outgoing {
        from: Contact {
            name: Some("测试".into()),
            address: "test@example.com".into(),
        },
        to: vec![Contact {
            name: None,
            address: "test@example.com".into(),
        }],
        bcc: vec![Contact {
            name: None,
            address: "hidden@example.com".into(),
        }],
        subject: subject.into(),
        text: "第一行\n.\n..点开头\n结束".into(),
        html: Some("<p>你好</p><img src=\"cid:logo@x\">".into()),
        attachments: vec![
            Attachment {
                content_type: "image/png".into(),
                data: vec![7; 300],
                content_id: Some("logo@x".into()),
                ..Default::default()
            },
            Attachment {
                file_name: "季度报告 2026.pdf".into(),
                content_type: "application/pdf".into(),
                data: (0..5000u32).map(|i| i as u8).collect(),
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 检查一封邮件从摘要到附件的完整读取，返回其编号。
async fn read_back(session: &mut ImapSession, subject: &str) -> u32 {
    let selected = session.select("INBOX").await.unwrap();
    let uids = session.uids_from(1, selected.exists).await.unwrap();
    let summaries = session.summaries(&uids).await.unwrap();
    assert_eq!(summaries.len(), uids.len());
    let summary = summaries
        .iter()
        .find(|s| s.headers.subject == subject)
        .unwrap_or_else(|| panic!("找不到 {subject}: {summaries:?}"));
    assert!(!summary.flags.seen);
    assert!(summary.received.is_some());
    assert_eq!(
        summary.headers.from.as_ref().unwrap().name.as_deref(),
        Some("测试")
    );

    let structure = summary.structure.as_ref().unwrap();
    assert!(structure.has_attachments());
    let text = &structure.text[0];
    let raw = session.part(summary.uid, &text.path, None).await.unwrap();
    let body = mime::decode_text(text, &raw).replace("\r\n", "\n");
    assert_eq!(body.trim_end(), "第一行\n.\n..点开头\n结束");
    let html = &structure.html[0];
    assert!(html.is_html());

    let pdf = structure
        .attachments
        .iter()
        .find(|p| p.content_type == "application/pdf")
        .unwrap();
    assert_eq!(pdf.file_name.as_deref(), Some("季度报告 2026.pdf"));
    assert!(pdf.attachment);
    let raw = session.part(summary.uid, &pdf.path, None).await.unwrap();
    let expected: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
    assert_eq!(mime::decode_bytes(pdf, &raw), expected);
    let logo = structure
        .attachments
        .iter()
        .find(|p| p.content_id.as_deref() == Some("logo@x"))
        .unwrap();
    assert!(!logo.attachment);

    let whole = session.message(summary.uid).await.unwrap();
    assert!(!String::from_utf8_lossy(&whole).contains("hidden@example.com"));
    // 读取正文不会把邮件标为已读，由用户操作决定。
    let flags = session.flags_from(summary.uid, None).await.unwrap();
    assert!(
        !flags
            .iter()
            .find(|(uid, _)| *uid == summary.uid)
            .unwrap()
            .1
            .seen
    );
    summary.uid
}

#[tokio::test]
#[ignore = "需要 GreenMail"]
async fn send_and_receive() {
    let _guard = MAILBOX.lock().await;
    let value = std::env::var("MA_TEST_GREENMAIL_SMTP").unwrap();
    let parts: Vec<&str> = value.split(':').collect();
    let endpoint = Endpoint {
        host: parts[0].into(),
        port: parts[1].parse().unwrap(),
        security: Security::Plain,
    };
    let dialer = Dialer::new(
        client_config_with_roots(RootCertStore::empty()).unwrap(),
        None,
    );
    let password = Credentials::Password(parts[3].to_owned().into());
    let config = SmtpConfig::new(endpoint, parts[2], password);
    let mut smtp = SmtpSession::connect(&dialer, &config).await.unwrap();
    let mail = sample("往返测试").compose();
    smtp.send("test@example.com", &mail.recipients, &mail.wire)
        .await
        .unwrap();
    smtp.quit().await;

    let mut session = connect("MA_TEST_GREENMAIL", false).await.unwrap();
    read_back(&mut session, "往返测试").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn mailbox_operations() {
    let _guard = MAILBOX.lock().await;
    let mut session = connect("MA_TEST_DOVECOT", false).await.unwrap();
    let mail = sample("操作测试").compose();
    let wire = String::from_utf8(mail.wire.clone()).unwrap();
    for _ in 0..3 {
        session.append("INBOX", wire.as_bytes()).await.unwrap();
    }
    let selected = session.select("INBOX").await.unwrap();
    let all = session.uids_from(1, selected.exists).await.unwrap();
    let [.., a, b, c] = all[..] else { panic!() };
    session
        .set_flag(&[a, b, c], Flag::Seen, false)
        .await
        .unwrap();
    assert_eq!(read_back(&mut session, "操作测试").await, a);

    let modseq = session.select("INBOX").await.unwrap().highest_modseq;
    session.set_flag(&[b], Flag::Flagged, true).await.unwrap();
    let changed = session.flags_from(1, modseq).await.unwrap();
    assert_eq!(changed.len(), 1, "只应返回有变化的邮件");
    assert_eq!(changed[0].0, b);
    assert!(changed[0].1.flagged && !changed[0].1.seen);

    // 查询范围在最大编号之后时，`n:*` 会返回最后一封，必须被过滤掉。
    let exists = session.select("INBOX").await.unwrap().exists;
    assert!(session.uids_from(c + 1, exists).await.unwrap().is_empty());
    assert_eq!(session.uids_before(b).await.unwrap().last(), Some(&a));
    assert!(session.uids_within(30).await.unwrap().contains(&c));

    assert_eq!(
        session.move_to(&[a], "Trash").await.unwrap(),
        Removal::Expunged
    );
    assert_eq!(
        session.delete_permanently(&[b]).await.unwrap(),
        Removal::Expunged
    );
    let left = session.uids_from(a, exists).await.unwrap();
    assert_eq!(left, [c]);
    assert!(matches!(
        session.part(a, "1", None).await,
        Err(ImapError::NotFound)
    ));
    session.select("Trash").await.unwrap();
    assert!(
        !session
            .uids_by_message_id(&mail.message_id)
            .await
            .unwrap()
            .is_empty()
    );
}
