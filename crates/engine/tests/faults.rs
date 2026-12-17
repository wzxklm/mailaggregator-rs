//! 服务器出现故障时的行为，重点是绝不误删本地邮件。

mod support;

use std::time::Duration;

use ma_auth::Providers;
use ma_engine::{
    AccountState, EngineError, VaultStatus,
    ma_store::{AuthKind, Scope},
};
use support::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn add(f: &Fixture, server: &FakeServer) -> i64 {
    f.engine
        .add_with_password(
            "a@example.com",
            settings("a", server.port, 1),
            "secret".to_owned().into(),
        )
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn faults_never_delete_local_mail() {
    let f = fixture().await;
    let server = FakeServer::start(3).await;
    let id = add(&f, &server).await;
    f.engine.sync_account(id).await.unwrap();
    let before = subjects(&f.engine, Scope::Account(id)).await;
    assert_eq!(before.len(), 3);

    let faults = [
        Fault::Disconnect,
        Fault::Partial,
        Fault::Refuse,
        Fault::Empty,
        Fault::Garbage,
    ];
    for fault in faults {
        server.change(|s| s.fault = fault);
        assert!(f.engine.sync_account(id).await.is_err(), "{fault:?}");
        assert_eq!(
            subjects(&f.engine, Scope::Account(id)).await,
            before,
            "{fault:?}"
        );
    }
    server.change(|s| {
        s.fault = Fault::None;
        s.uid_validity = None;
    });
    assert!(f.engine.sync_account(id).await.is_err());
    server.change(|s| {
        s.uid_validity = Some(1);
        s.omit_exists = true;
    });
    assert!(f.engine.sync_account(id).await.is_err());
    assert_eq!(subjects(&f.engine, Scope::Account(id)).await, before);

    // 恢复正常后，服务器上真正删除的邮件才会从本地消失。
    server.change(|s| {
        s.omit_exists = false;
        s.mails.remove(0);
    });
    f.engine.sync_account(id).await.unwrap();
    let mut left = subjects(&f.engine, Scope::Account(id)).await;
    left.sort();
    assert_eq!(left, ["m2", "m3"]);
}

#[tokio::test]
async fn incomplete_folder_list_keeps_local_folders() {
    let f = fixture().await;
    let server = FakeServer::start(1).await;
    let id = add(&f, &server).await;
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(f.engine.folders(id).await.unwrap().len(), 2);

    server.change(|s| s.list = "");
    let _ = f.engine.sync_account(id).await;
    assert_eq!(f.engine.folders(id).await.unwrap().len(), 2);
    assert_eq!(subjects(&f.engine, Scope::Account(id)).await.len(), 1);

    server.change(|s| s.list = "* LIST () \"/\" INBOX\r\n");
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(f.engine.folders(id).await.unwrap().len(), 1);
}

/// 原版用邮件总数判断新邮件：一删一收时总数不变，会漏报。
#[tokio::test]
async fn arrival_is_detected_when_the_count_is_unchanged() {
    let f = fixture().await;
    let server = FakeServer::start(3).await;
    let id = add(&f, &server).await;
    let mut events = f.engine.subscribe();
    f.engine.sync_account(id).await.unwrap();
    assert!(arrived(&mut events).is_empty(), "首次同步不应通知");

    server.change(|s| drop(s.mails.remove(1)));
    server.deliver();
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(arrived(&mut events), ["m4"]);
    assert_eq!(subjects(&f.engine, Scope::Unified).await.len(), 3);

    f.engine.sync_account(id).await.unwrap();
    assert!(arrived(&mut events).is_empty(), "同一封邮件只通知一次");
}

/// 原版首次同步时为空的文件夹，之后永远收不到新邮件。
#[tokio::test]
async fn initially_empty_folder_receives_mail() {
    let f = fixture().await;
    let server = FakeServer::start(0).await;
    let id = add(&f, &server).await;
    let mut events = f.engine.subscribe();
    f.engine.sync_account(id).await.unwrap();
    server.deliver();
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(subjects(&f.engine, Scope::Account(id)).await, ["m1"]);
    assert_eq!(arrived(&mut events), ["m1"]);
}

#[tokio::test]
async fn renumbered_folder_is_reloaded() {
    let f = fixture().await;
    let server = FakeServer::start(2).await;
    let id = add(&f, &server).await;
    f.engine.sync_account(id).await.unwrap();
    let mut events = f.engine.subscribe();
    server.change(|s| {
        s.uid_validity = Some(2);
        s.mails = vec![Mail {
            subject: "new".into(),
            ..mail(1)
        }];
    });

    // 编号已经失效，不能用旧编号操作另一封邮件。
    let query = ma_engine::ma_store::MessageQuery {
        scope: Scope::Account(id),
        unread_only: false,
        flagged_only: false,
        before: None,
        limit: 10,
    };
    let old = f.engine.messages(query).await.unwrap()[0].id;
    let err = f.engine.set_read(&[old], true).await.unwrap_err();
    assert_eq!(err.code(), "stale");

    f.engine.sync_account(id).await.unwrap();
    assert_eq!(subjects(&f.engine, Scope::Account(id)).await, ["new"]);
    assert!(arrived(&mut events).is_empty());
}

#[tokio::test]
async fn login_is_requested_only_after_repeated_rejection() {
    let f = fixture().await;
    let server = FakeServer::start(1).await;

    server.change(|s| s.reject_login = true);
    let result = f
        .engine
        .add_with_password(
            "a@example.com",
            settings("a", server.port, 1),
            "wrong".to_owned().into(),
        )
        .await;
    assert_eq!(result.unwrap_err().code(), "login_rejected");
    assert!(f.engine.accounts().await.unwrap().is_empty());

    server.change(|s| s.reject_login = false);
    let id = add(&f, &server).await;
    let duplicate = f
        .engine
        .add_with_password(
            "A@Example.com",
            settings("a", server.port, 1),
            "secret".to_owned().into(),
        )
        .await;
    assert_eq!(duplicate.unwrap_err().code(), "duplicate_account");

    f.engine.sync_account(id).await.unwrap();
    server.change(|s| s.reject_login = true);
    f.engine.set_enabled(id, true).await.unwrap();
    for needs_login in [false, true] {
        assert!(f.engine.sync_account(id).await.is_err());
        let state = f.engine.states()[&id].clone();
        assert_eq!(
            matches!(state, AccountState::NeedsLogin(_)),
            needs_login,
            "{state:?}"
        );
    }
    // 重新输入密码后恢复，本地邮件仍在。
    server.change(|s| s.reject_login = false);
    f.engine
        .change_password(id, "new".to_owned().into())
        .await
        .unwrap();
    f.engine.sync_account(id).await.unwrap();
    assert_eq!(subjects(&f.engine, Scope::Account(id)).await.len(), 1);
}

#[tokio::test]
async fn background_sync_follows_the_live_switch() {
    let f = fixture().await;
    let server = FakeServer::start(1).await;
    let id = add(&f, &server).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.state.lock().unwrap().logins,
        1,
        "未开启时只有添加时的登录"
    );

    let mut events = f.engine.subscribe();
    f.engine.set_live(true);
    wait_for(&mut events, |e| {
        is_state(e, |s| *s == AccountState::Polling)
    })
    .await;
    assert_eq!(subjects(&f.engine, Scope::Unified).await, ["m1"]);

    f.engine.set_enabled(id, false).await.unwrap();
    wait_for(&mut events, |e| {
        is_state(e, |s| *s == AccountState::Disabled)
    })
    .await;
    assert!(subjects(&f.engine, Scope::Unified).await.is_empty());

    f.engine.delete_account(id).await.unwrap();
    assert!(f.engine.accounts().await.unwrap().is_empty());
    assert!(f.engine.states().is_empty());
}

#[tokio::test]
async fn accounts_survive_restart() {
    let f = fixture().await;
    let server = FakeServer::start(2).await;
    let id = add(&f, &server).await;
    f.engine.shutdown().await;
    let engine = open_engine(
        f.dir.path(),
        f.store.clone(),
        Providers::built_in().unwrap(),
    )
    .await;
    engine.sync_account(id).await.unwrap();
    assert_eq!(subjects(&engine, Scope::Account(id)).await.len(), 2);
}

/// 模拟授权服务器：第 n 次请求返回 `access-n`。
async fn token_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut count = 0;
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = String::new();
            let mut buf = [0u8; 4096];
            while !request.contains("grant_type=") {
                let n = socket.read(&mut buf).await.unwrap();
                request.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            count += 1;
            let body = format!(
                r#"{{"access_token":"access-{count}","refresh_token":"r-{count}","expires_in":3600}}"#
            );
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    url
}

fn providers(token_endpoint: &str) -> Providers {
    Providers::from_json(&format!(
        r#"[{{"id":"test","name":"Test","hosts":["127.0.0.1"],
            "authorization_endpoint":"https://auth.example/authorize",
            "token_endpoint":"{token_endpoint}","scopes":["mail"],"app_password":false,
            "clients":[{{"platforms":["desktop","android"],"client_id":"id",
            "redirect":{{"kind":"loopback","host":"127.0.0.1","path":"/"}}}}]}}]"#
    ))
    .unwrap()
}

/// 代替浏览器：直接访问回调地址。
fn approve(url: &url::Url) {
    let get = |name: &str| {
        let pair = url.query_pairs().find(|(key, _)| key == name);
        pair.unwrap().1.into_owned()
    };
    let redirect: url::Url = get("redirect_uri").parse().unwrap();
    let request = format!("GET /?code=c&state={} HTTP/1.1\r\n\r\n", get("state"));
    tokio::spawn(async move {
        let address = ("127.0.0.1", redirect.port().unwrap());
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(request.as_bytes()).await.unwrap();
        let _ = socket.read_to_end(&mut Vec::new()).await;
    });
}

#[tokio::test]
async fn oauth_account_is_added_and_reauthorized() {
    let f = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let engine = open_engine(
        dir.path(),
        f.store.clone(),
        providers(&token_server().await),
    )
    .await;
    let server = FakeServer::start(1).await;
    let mut settings = settings("a", server.port, 1);
    settings.auth = AuthKind::Oauth {
        provider: "test".into(),
    };

    // 令牌无法登录时不保存账号。
    server.change(|s| s.reject_login = true);
    let result = engine
        .add_with_oauth("a@example.com", settings.clone(), approve)
        .await;
    assert_eq!(result.unwrap_err().code(), "login_rejected");
    assert!(engine.accounts().await.unwrap().is_empty());

    server.change(|s| s.reject_login = false);
    let account = engine
        .add_with_oauth("a@example.com", settings.clone(), approve)
        .await
        .unwrap();
    engine.sync_account(account.id).await.unwrap();
    engine.reauthorize(account.id, approve).await.unwrap();
    engine.sync_account(account.id).await.unwrap();
    assert_eq!(subjects(&engine, Scope::Account(account.id)).await, ["m1"]);

    // 用户关闭授权窗口后可以立即取消。
    let canceller = engine.clone();
    let result = engine
        .reauthorize(account.id, move |_| canceller.cancel_authorization())
        .await;
    assert!(matches!(result, Err(EngineError::Cancelled)));

    // 令牌不能发给其他服务器。
    settings.imap.host = "imap.evil.example".into();
    let result = engine.update_account(account.id, settings).await;
    assert_eq!(result.unwrap_err().code(), "unknown_provider");
}

#[tokio::test]
async fn lost_key_requires_login_but_keeps_mail() {
    let f = fixture().await;
    let server = FakeServer::start(1).await;
    let id = add(&f, &server).await;
    f.engine.sync_account(id).await.unwrap();
    f.engine.shutdown().await;

    f.store.delete().unwrap();
    let engine = open_engine(
        f.dir.path(),
        f.store.clone(),
        Providers::built_in().unwrap(),
    )
    .await;
    assert_eq!(engine.vault_status(), VaultStatus::KeyLost);
    assert_eq!(engine.sync_account(id).await.unwrap_err().code(), "vault");

    let store = f.store.clone();
    let status = engine.reset_vault(move || Ok(store)).await.unwrap();
    assert_eq!(status, VaultStatus::Unlocked);
    assert_eq!(
        engine.sync_account(id).await.unwrap_err().code(),
        "login_expired"
    );
    assert!(matches!(engine.states()[&id], AccountState::NeedsLogin(_)));
    engine
        .change_password(id, "secret".to_owned().into())
        .await
        .unwrap();
    engine.sync_account(id).await.unwrap();
    assert_eq!(subjects(&engine, Scope::Account(id)).await, ["m1"]);
}
