//! 对真实邮件服务器的端到端测试，由 `scripts/mail-servers.sh` 提供环境。

#![cfg(target_os = "linux")]

mod support;

use std::time::Duration;

use ma_engine::{
    AccountState, Draft, Event, File, Language, Quote, ReplyKind, SentCopy,
    ma_store::{MessageInfo, MessageQuery, Scope},
};
use support::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

fn port(variable: &str) -> u16 {
    let value = std::env::var(variable).unwrap_or_else(|_| panic!("需要设置 {variable}"));
    value.split(':').nth(1).unwrap().parse().unwrap()
}

/// 模拟另一台设备，直接执行命令。
async fn device(user: &str, commands: &[String]) {
    let socket = TcpStream::connect(("127.0.0.1", port("MA_TEST_DOVECOT")))
        .await
        .unwrap();
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    lines.next_line().await.unwrap();
    let login = [format!("LOGIN {user} secret")];
    for command in login.iter().chain(commands) {
        write
            .write_all(format!("x {command}\r\n").as_bytes())
            .await
            .unwrap();
        loop {
            let line = lines.next_line().await.unwrap().unwrap();
            if let Some(status) = line.strip_prefix("x ") {
                assert!(status.starts_with("OK"), "{command}: {status}");
                break;
            }
        }
    }
}

fn append(folder: &str, subject: &str, date: &str) -> String {
    let mail =
        format!("Subject: {subject}\r\nFrom: b@x.com\r\nMessage-ID: <{subject}@x>\r\n\r\nhi");
    // 非同步字面量，省去等待服务器确认。
    format!("APPEND {folder} {date}{{{}+}}\r\n{mail}", mail.len())
}

async fn add(f: &Fixture, user: &str) -> i64 {
    let settings = settings(
        user,
        port("MA_TEST_DOVECOT"),
        port("MA_TEST_GREENMAIL_SMTP"),
    );
    let email = format!("{user}@example.com");
    let password = "secret".to_owned().into();
    let account = f.engine.add_with_password(&email, settings, password).await;
    account.unwrap().id
}

async fn list(f: &Fixture, scope: Scope) -> Vec<MessageInfo> {
    let query = MessageQuery {
        scope,
        unread_only: false,
        flagged_only: false,
        before: None,
        limit: 500,
    };
    f.engine.messages(query).await.unwrap()
}

async fn folder(f: &Fixture, account: i64, path: &str) -> i64 {
    let folders = f.engine.folders(account).await.unwrap();
    folders.iter().find(|f| f.path == path).unwrap().id
}

#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn push_flags_and_deletion() {
    let f = fixture().await;
    let id = add(&f, "push").await;
    let mut events = f.engine.subscribe();
    f.engine.set_live(true);
    wait_for(&mut events, |e| {
        is_state(e, |s| *s == AccountState::Watching)
    })
    .await;

    device(
        "push",
        &[append("INBOX", "one", ""), append("INBOX", "two", "")],
    )
    .await;
    let mut seen = Vec::new();
    wait_for(&mut events, |event| {
        if let Event::NewMail { messages, .. } = event {
            seen.extend(messages.iter().map(|m| m.subject.clone()));
        }
        seen.len() == 2
    })
    .await;
    let mails = list(&f, Scope::Unified).await;
    assert!(mails.iter().all(|m| !m.is_read && m.preview == "hi"));
    let one = mails.iter().find(|m| m.subject == "one").unwrap().id;
    let two = mails.iter().find(|m| m.subject == "two").unwrap().id;

    // 另一台设备修改标志后，这里会更新。
    let other = ["SELECT INBOX".into(), "UID STORE 1 +FLAGS (\\Seen)".into()];
    device("push", &other).await;
    f.engine.sync_account(id).await.unwrap();
    assert!(
        list(&f, Scope::Unified)
            .await
            .iter()
            .any(|m| m.id == one && m.is_read)
    );

    f.engine.set_flagged(&[two], true).await.unwrap();
    f.engine.set_read(&[two], true).await.unwrap();
    f.engine.set_read(&[one], false).await.unwrap();
    f.engine.sync_account(id).await.unwrap();
    let mails = list(&f, Scope::Unified).await;
    let state = |id| {
        let mail = mails.iter().find(|m| m.id == id).unwrap();
        (mail.is_read, mail.is_flagged)
    };
    assert_eq!((state(one), state(two)), ((false, false), (true, true)));

    // 第一次删除进入回收站，再次删除才永久删除，
    // 并且不影响回收站里其他已标记删除的邮件。
    device(
        "push",
        &[
            append("Trash", "marked", ""),
            "SELECT Trash".into(),
            "STORE 1 +FLAGS (\\Deleted)".into(),
        ],
    )
    .await;
    f.engine.delete_messages(&[one], false).await.unwrap();
    let trash = folder(&f, id, "Trash").await;
    f.engine.sync_folder(trash).await.unwrap();
    let trashed = list(&f, Scope::Folder(trash)).await;
    assert_eq!(trashed.len(), 1);
    assert_eq!(trashed[0].subject, "one");
    f.engine
        .delete_messages(&[trashed[0].id], false)
        .await
        .unwrap();
    f.engine.sync_folder(trash).await.unwrap();
    assert!(list(&f, Scope::Folder(trash)).await.is_empty());
    device(
        "push",
        &[
            "SELECT Trash".into(),
            "UID FETCH 1 FLAGS".into(),
            "STORE 1 -FLAGS (\\Deleted)".into(),
        ],
    )
    .await;
    f.engine.sync_folder(trash).await.unwrap();
    assert_eq!(list(&f, Scope::Folder(trash)).await[0].subject, "marked");
    f.engine.shutdown().await;
}

#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn older_mail_is_loaded_on_demand() {
    let f = fixture().await;
    let old: Vec<String> = (0..120)
        .map(|n| {
            append(
                "INBOX",
                &format!("old{n}"),
                "\"01-Jan-2020 00:00:00 +0000\" ",
            )
        })
        .collect();
    device("older", &old).await;
    let id = add(&f, "older").await;
    let mut events = f.engine.subscribe();
    f.engine.sync_account(id).await.unwrap();
    let inbox = folder(&f, id, "INBOX").await;
    let mut counts = Vec::new();
    for _ in 0..3 {
        let info = f.engine.folders(id).await.unwrap();
        let more = info.iter().find(|f| f.id == inbox).unwrap().has_more;
        counts.push((list(&f, Scope::Folder(inbox)).await.len(), more));
        f.engine.load_older(inbox).await.unwrap();
    }
    assert_eq!(counts, [(50, true), (100, true), (120, false)]);
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(list(&f, Scope::Folder(inbox)).await.len(), 120);
    assert!(arrived(&mut events).is_empty(), "旧邮件不应通知");
}

#[tokio::test]
#[ignore = "需要 Dovecot 和 GreenMail"]
async fn compose_reply_and_forward() {
    let f = fixture().await;
    let id = add(&f, "test").await;
    let draft = |subject: &str, quote| Draft {
        account_id: id,
        to: "朋友 <test@example.com>".into(),
        cc: String::new(),
        bcc: "hidden@example.com".into(),
        subject: subject.into(),
        text: "新内容".into(),
        quote,
        language: Language::Zh,
        forwarded: Vec::new(),
    };
    let file = File {
        name: "报告.txt".into(),
        content_type: "text/plain".into(),
        data: "附件内容".into(),
    };
    f.engine.sync_account(id).await.unwrap();
    let sent = f.engine.send(draft("引擎发信", None), vec![file]).await;
    assert_eq!(sent.unwrap(), SentCopy::Saved);

    let folder_id = folder(&f, id, "Sent").await;
    f.engine.sync_folder(folder_id).await.unwrap();
    let mails = list(&f, Scope::Folder(folder_id)).await;
    let original = mails.iter().find(|m| m.subject == "引擎发信").unwrap();
    assert!(original.is_read && original.has_attachments);

    let view = f.engine.open_message(original.id).await.unwrap();
    assert!(view.body.html.contains("新内容"));
    let attachment = view.detail.attachments[0].id;
    assert_eq!(
        f.engine.download(attachment).await.unwrap(),
        "附件内容".as_bytes()
    );

    // 用户改过的主题和收件人原样使用，引用只出现一次。
    let prefilled = f
        .engine
        .prepare_reply(original.id, ReplyKind::Forward)
        .await
        .unwrap();
    assert_eq!(prefilled.subject, "Fwd: 引擎发信");
    assert_eq!(prefilled.attachments.len(), 1);
    let mut forward = draft(
        "改过的主题",
        Some(Quote {
            message_id: original.id,
            kind: ReplyKind::Forward,
        }),
    );
    forward.text = "转给你".into();
    forward.forwarded = vec![attachment];
    f.engine.send(forward, Vec::new()).await.unwrap();
    f.engine.sync_folder(folder_id).await.unwrap();
    let mails = list(&f, Scope::Folder(folder_id)).await;
    let copy = mails.iter().find(|m| m.subject == "改过的主题").unwrap();
    let view = f.engine.open_message(copy.id).await.unwrap();
    assert_eq!(view.body.html.matches("新内容").count(), 1);
    assert_eq!(view.detail.attachments[0].file_name, "报告.txt");
    f.engine.check_smtp(id).await.unwrap();
}

#[tokio::test]
#[ignore = "需要 Dovecot"]
async fn user_actions_interrupt_a_long_sync() {
    let f = fixture().await;
    let many: Vec<String> = (0..450)
        .map(|n| append("INBOX", &format!("m{n}"), ""))
        .collect();
    device("busy", &many).await;
    let id = add(&f, "busy").await;
    let mut events = f.engine.subscribe();
    let engine = f.engine.clone();
    let sync = tokio::spawn(async move { engine.sync_account(id).await });
    wait_for(&mut events, |e| matches!(e, Event::MessagesChanged { .. })).await;
    let first = list(&f, Scope::Account(id)).await[0].id;
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, f.engine.set_read(&[first], true))
        .await
        .unwrap()
        .unwrap();
    assert!(!sync.is_finished(), "操作应当在同步途中完成");
    sync.await.unwrap().unwrap();
    assert_eq!(list(&f, Scope::Account(id)).await.len(), 450);
}
