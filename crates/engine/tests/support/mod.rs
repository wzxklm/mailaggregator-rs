//! 可以注入故障的 IMAP 服务器，只实现同步所需的命令。

#![allow(dead_code)]

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use ma_auth::Providers;
use ma_engine::{
    AccountState, Engine, Event,
    ma_net::{Endpoint, Security, client_config_with_roots},
    ma_store::{AccountSettings, AuthKind, KeyStore, MemoryKeyStore, MessageQuery, Scope},
};
use rustls::RootCertStore;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::broadcast::Receiver,
    time::timeout,
};

#[derive(Clone, Debug)]
pub struct Mail {
    pub uid: u32,
    pub subject: String,
    pub flags: &'static str,
}

/// 收到 `UID SEARCH` 时的故障。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Fault {
    #[default]
    None,
    Disconnect,
    /// 返回一部分结果后断开。
    Partial,
    Refuse,
    /// 明明有邮件，却回答没有。
    Empty,
    Garbage,
}

#[derive(Debug)]
pub struct State {
    pub mails: Vec<Mail>,
    pub uid_next: u32,
    pub uid_validity: Option<u32>,
    pub omit_exists: bool,
    pub reject_login: bool,
    pub fault: Fault,
    /// 文件夹列表中是否包含除收件箱以外的文件夹。
    pub list: &'static str,
    pub logins: u32,
}

#[derive(Clone)]
pub struct FakeServer {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
}

pub const FULL_LIST: &str =
    "* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\Trash) \"/\" Trash\r\n";

impl FakeServer {
    pub async fn start(count: u32) -> Self {
        let state = State {
            mails: (1..=count).map(mail).collect(),
            uid_next: count + 1,
            uid_validity: Some(1),
            omit_exists: false,
            reject_login: false,
            fault: Fault::None,
            list: FULL_LIST,
            logins: 0,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            state: Arc::new(Mutex::new(state)),
        };
        let state = server.state.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, state.clone()));
            }
        });
        server
    }

    pub fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    pub fn deliver(&self) {
        self.change(|s| {
            s.mails.push(mail(s.uid_next));
            s.uid_next += 1;
        });
    }
}

pub fn mail(uid: u32) -> Mail {
    Mail {
        uid,
        subject: format!("m{uid}"),
        flags: "",
    }
}

async fn serve(socket: TcpStream, state: Arc<Mutex<State>>) {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let hello = "* OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=XOAUTH2] ready\r\n";
    if write.write_all(hello.as_bytes()).await.is_err() {
        return;
    }
    while let Ok(Some(line)) = lines.next_line().await {
        let (tag, command) = line.split_once(' ').unwrap_or((&line, ""));
        let Some(reply) = respond(tag, command, &state) else {
            return;
        };
        let (reply, close) = reply;
        if write.write_all(reply.as_bytes()).await.is_err() || close {
            return;
        }
    }
}

/// 返回回复内容，以及是否随后断开。
fn respond(tag: &str, command: &str, state: &Mutex<State>) -> Option<(String, bool)> {
    let mut s = state.lock().unwrap();
    let ok = format!("{tag} OK done\r\n");
    let upper = command.to_ascii_uppercase();
    let caps = "* CAPABILITY IMAP4rev1 SASL-IR AUTH=XOAUTH2\r\n";
    let body = if upper.starts_with("LOGIN") || upper.starts_with("AUTHENTICATE") {
        s.logins += 1;
        if s.reject_login {
            return Some((format!("{tag} NO [AUTHENTICATIONFAILED] no\r\n"), false));
        }
        String::new()
    } else if upper.starts_with("CAPABILITY") {
        caps.into()
    } else if upper.starts_with("LIST") {
        s.list.into()
    } else if upper.starts_with("SELECT") {
        let inbox = upper.contains("INBOX");
        let count = if inbox { s.mails.len() } else { 0 };
        let mut text = String::from("* FLAGS (\\Seen)\r\n");
        if !s.omit_exists {
            text += &format!("* {count} EXISTS\r\n");
        }
        if let Some(validity) = s.uid_validity {
            text += &format!("* OK [UIDVALIDITY {validity}] v\r\n");
        }
        text + &format!(
            "* OK [UIDNEXT {}] n\r\n",
            if inbox { s.uid_next } else { 1 }
        )
    } else if upper.starts_with("UID SEARCH") {
        let start: u32 = upper
            .split_once("UID SEARCH UID ")
            .and_then(|(_, range)| range.split(':').next()?.parse().ok())
            .unwrap_or(1);
        let uids: Vec<String> = s
            .mails
            .iter()
            .filter(|m| m.uid >= start)
            .map(|m| m.uid.to_string())
            .collect();
        let result = format!("* SEARCH {}\r\n", uids.join(" "));
        match s.fault {
            Fault::None => result,
            Fault::Disconnect => return None,
            Fault::Partial => return Some(("* SEARCH 1".into(), true)),
            Fault::Refuse => return Some((format!("{tag} NO try later\r\n"), false)),
            Fault::Empty => "* SEARCH\r\n".into(),
            Fault::Garbage => "* SEARCH 1 2 x-not-a-number\r\n".into(),
        }
    } else if upper.starts_with("UID FETCH") {
        fetch(command, &s.mails)
    } else {
        String::new()
    };
    Some((body + &ok, false))
}

fn fetch(command: &str, mails: &[Mail]) -> String {
    let set = command.split(' ').nth(2).unwrap_or_default();
    let wanted = |uid: u32| {
        set.split(',').any(|range| {
            let (start, end) = range.split_once(':').unwrap_or((range, range));
            let start: u32 = start.parse().unwrap_or(0);
            let end: u32 = end.parse().unwrap_or(u32::MAX);
            (start..=end).contains(&uid)
        })
    };
    let mut out = String::new();
    for (index, mail) in mails.iter().enumerate().filter(|(_, m)| wanted(m.uid)) {
        let mut items = format!("UID {} FLAGS ({})", mail.uid, mail.flags);
        if command.contains("INTERNALDATE") {
            items += " INTERNALDATE \"01-Dec-2026 10:00:00 +0000\" RFC822.SIZE 100";
        }
        if command.contains("BODYSTRUCTURE") {
            items +=
                " BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 5 1)";
        }
        if let Some((_, rest)) = command.split_once("BODY.PEEK[") {
            let section = rest.split(']').next().unwrap_or_default();
            let (data, origin) = if section.starts_with("HEADER") {
                let text = format!("Subject: {}\r\nFrom: a@x.com\r\n\r\n", mail.subject);
                (text, "")
            } else {
                let origin = if rest.contains("]<") { "<0>" } else { "" };
                ("hello".to_owned(), origin)
            };
            items += &format!(" BODY[{section}]{origin} {{{}}}\r\n{data}", data.len());
        }
        out += &format!("* {} FETCH ({items})\r\n", index + 1);
    }
    out
}

pub async fn open_engine(dir: &Path, store: Arc<dyn KeyStore>, providers: Providers) -> Engine {
    let tls = client_config_with_roots(RootCertStore::empty()).unwrap();
    Engine::open_with(dir, move || Ok(store), tls, providers)
        .await
        .unwrap()
}

pub struct Fixture {
    pub engine: Engine,
    pub store: Arc<dyn KeyStore>,
    pub dir: tempfile::TempDir,
}

pub async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::default());
    let engine = open_engine(dir.path(), store.clone(), Providers::built_in().unwrap()).await;
    Fixture { engine, store, dir }
}

pub fn local(port: u16) -> Endpoint {
    Endpoint {
        host: "127.0.0.1".into(),
        port,
        security: Security::Plain,
    }
}

pub fn settings(user: &str, imap: u16, smtp: u16) -> AccountSettings {
    AccountSettings {
        display_name: Some("测试".into()),
        user: user.into(),
        imap: local(imap),
        smtp: local(smtp),
        auth: AuthKind::Password,
        proxy: None,
        enabled: true,
        use_idle: true,
    }
}

/// 列出收件箱的主题，从新到旧。
pub async fn subjects(engine: &Engine, scope: Scope) -> Vec<String> {
    let query = MessageQuery {
        scope,
        unread_only: false,
        flagged_only: false,
        before: None,
        limit: 500,
    };
    let mut list = engine.messages(query).await.unwrap();
    list.sort_by_key(|m| std::cmp::Reverse((m.date, m.id)));
    list.into_iter().map(|m| m.subject).collect()
}

/// 已经收到的新邮件通知中的主题。
pub fn arrived(events: &mut Receiver<Event>) -> Vec<String> {
    let mut subjects = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::NewMail { messages, .. } = event {
            subjects.extend(messages.into_iter().map(|m| m.subject));
        }
    }
    subjects
}

pub async fn wait_for(events: &mut Receiver<Event>, mut found: impl FnMut(&Event) -> bool) {
    timeout(Duration::from_secs(20), async {
        while !found(&events.recv().await.unwrap()) {}
    })
    .await
    .expect("没有等到预期的事件");
}

pub fn is_state(event: &Event, wanted: impl Fn(&AccountState) -> bool) -> bool {
    matches!(event, Event::AccountState { state, .. } if wanted(state))
}
