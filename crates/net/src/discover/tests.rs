use std::{collections::HashMap, sync::Mutex, time::Duration};

use super::*;

#[derive(Default)]
struct Fake {
    pages: HashMap<String, (u64, String)>,
    mx: Vec<&'static str>,
    srv: HashMap<String, Srv>,
    requested: Mutex<Vec<String>>,
}

impl Fake {
    fn page(mut self, url: &str, delay_ms: u64, xml: String) -> Self {
        self.pages.insert(url.into(), (delay_ms, xml));
        self
    }

    fn record(mut self, name: &str, host: &str, port: u16) -> Self {
        let srv = Srv {
            priority: 0,
            weight: 0,
            host: host.into(),
            port,
        };
        self.srv.insert(name.into(), srv);
        self
    }
}

impl DiscoveryIo for Fake {
    async fn get(&self, url: String) -> Option<String> {
        self.requested.lock().unwrap().push(url.clone());
        let Some((delay, xml)) = self.pages.get(&url) else {
            // 模拟没有响应、直到超时的主机。
            tokio::time::sleep(Duration::from_secs(10)).await;
            return None;
        };
        tokio::time::sleep(Duration::from_millis(*delay)).await;
        Some(xml.clone())
    }

    async fn mx(&self, _: &str) -> Vec<String> {
        self.mx.iter().map(|s| s.to_string()).collect()
    }

    async fn srv(&self, name: String) -> Vec<Srv> {
        self.srv.get(&name).cloned().into_iter().collect()
    }
}

fn xml(host: &str, socket: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><clientConfig version="1.1"><emailProvider id="x">
        <incomingServer type="pop3"><hostname>pop.x</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
        <incomingServer type="imap"><hostname>{host}</hostname><port>993</port><socketType>{socket}</socketType>
        <username>%EMAILLOCALPART%</username></incomingServer>
        <outgoingServer type="smtp"><hostname>smtp.%EMAILDOMAIN%</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>
        </emailProvider></clientConfig>"#
    )
}

const OWN: &str = "https://autoconfig.example.com/mail/config-v1.1.xml";
const OWN_HTTP: &str = "http://autoconfig.example.com/mail/config-v1.1.xml";
const DATABASE: &str = "https://autoconfig.thunderbird.net/v1.1/example.com";

#[tokio::test(start_paused = true)]
async fn prefers_own_configuration_and_fills_placeholders() {
    let io = Fake::default()
        .page(OWN, 500, xml("imap.own.com", "SSL"))
        .page(DATABASE, 1, xml("imap.db.com", "SSL"));
    let found = discover(&io, " Me@Example.com ").await.unwrap();
    assert_eq!(found.imap.host, "imap.own.com");
    assert_eq!(found.imap.security, Security::Tls);
    assert_eq!(found.user, "Me");
    let smtp = found.smtp.unwrap();
    assert_eq!(
        (smtp.host.as_str(), smtp.security),
        ("smtp.example.com", Security::StartTls)
    );
    assert!(!found.needs_confirmation);
}

#[tokio::test(start_paused = true)]
async fn slow_source_does_not_hold_up_a_good_answer() {
    let io = Fake::default().page(DATABASE, 100, xml("imap.db.com", "SSL"));
    let started = tokio::time::Instant::now();
    let found = discover(&io, "me@example.com").await.unwrap();
    assert_eq!(found.imap.host, "imap.db.com");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn plaintext_source_never_wins_and_requires_confirmation() {
    let io = Fake::default()
        .page(OWN_HTTP, 1, xml("imap.evil.com", "SSL"))
        .page(DATABASE, 3000, xml("imap.db.com", "SSL"));
    let found = discover(&io, "me@example.com").await.unwrap();
    assert_eq!(found.imap.host, "imap.db.com");

    let io = Fake::default().page(OWN_HTTP, 1, xml("imap.evil.com", "SSL"));
    let found = discover(&io, "me@example.com").await.unwrap();
    assert!(found.needs_confirmation);
}

#[tokio::test(start_paused = true)]
async fn unencrypted_servers_are_ignored() {
    let io = Fake::default().page(OWN, 1, xml("imap.own.com", "plain"));
    assert!(discover(&io, "me@example.com").await.is_none());
}

#[tokio::test(start_paused = true)]
async fn mx_leads_to_the_hosting_provider() {
    let mut io = Fake::default().page(
        "https://autoconfig.thunderbird.net/v1.1/google.com",
        1,
        xml("imap.gmail.com", "SSL"),
    );
    io.mx = vec!["aspmx.l.google.com."];
    let found = discover(&io, "me@example.com").await.unwrap();
    assert_eq!(found.imap.host, "imap.gmail.com");
    assert!(!found.needs_confirmation);

    // 公共后缀：不能把 co.uk 当作服务商域名。
    let io = Fake {
        mx: vec!["mx1.provider.co.uk"],
        ..Default::default()
    };
    discover(&io, "me@example.com").await;
    let requested = io.requested.lock().unwrap();
    assert!(
        requested
            .iter()
            .any(|u| u.ends_with("/v1.1/provider.co.uk"))
    );
    assert!(!requested.iter().any(|u| u.ends_with("/v1.1/co.uk")));
}

#[tokio::test(start_paused = true)]
async fn provider_found_through_dns_must_be_confirmed() {
    let mut io = Fake::default().page(
        "https://autoconfig.evil.com/mail/config-v1.1.xml",
        1,
        xml("imap.evil.com", "SSL"),
    );
    io.mx = vec!["mx.evil.com"];
    let found = discover(&io, "me@example.com").await.unwrap();
    assert!(found.needs_confirmation);
}

#[tokio::test(start_paused = true)]
async fn tencent_enterprise_is_not_confused_with_qq_mail() {
    let io = Fake {
        mx: vec!["mxbiz1.qq.com."],
        ..Default::default()
    };
    let found = discover(&io, "me@example.com").await.unwrap();
    assert_eq!(found.imap.host, "imap.exmail.qq.com");

    let mut io = Fake::default().page(
        "https://autoconfig.thunderbird.net/v1.1/qq.com",
        1,
        xml("imap.qq.com", "SSL"),
    );
    io.mx = vec!["mx3.qq.com."];
    let found = discover(&io, "me@foxmail.com").await.unwrap();
    assert_eq!(found.imap.host, "imap.qq.com");
}

#[tokio::test(start_paused = true)]
async fn service_records_need_confirmation_when_leaving_the_domain() {
    let io = Fake::default()
        .record("_imaps._tcp.example.com.", "mail.example.com.", 993)
        .record("_submission._tcp.example.com.", "mail.example.com.", 587);
    let found = discover(&io, "me@example.com").await.unwrap();
    assert_eq!(found.imap.host, "mail.example.com");
    assert_eq!(found.smtp.unwrap().security, Security::StartTls);
    assert!(!found.needs_confirmation);

    let io = Fake::default().record("_imaps._tcp.example.com.", "mail.other.com.", 993);
    assert!(
        discover(&io, "me@example.com")
            .await
            .unwrap()
            .needs_confirmation
    );

    let io = Fake::default().record("_imaps._tcp.example.com.", ".", 0);
    assert!(discover(&io, "me@example.com").await.is_none());
}

#[test]
fn addresses_are_validated() {
    assert_eq!(
        split_address("\"a@b\"@例子.com").unwrap(),
        ("\"a@b\"".into(), "xn--fsqu00a.com".into())
    );
    for bad in [
        "",
        "me",
        "@x.com",
        "me@",
        "me@localhost",
        "me@[1.2.3.4]",
        "me@1.2.3.4",
        "a b@x.com",
        "me@x.com/../y",
    ] {
        assert!(split_address(bad).is_none(), "{bad}");
    }
}

#[test]
fn malformed_xml_is_rejected() {
    let entity = r#"<!DOCTYPE x [<!ENTITY a "b">]><clientConfig/>"#;
    for bad in ["", "<html>", "not xml", "<clientConfig/>", entity] {
        assert!(autoconfig::parse(bad, "me", "example.com").is_none());
    }
    let injected = xml("imap.own.com/evil", "SSL");
    assert!(autoconfig::parse(&injected, "me", "example.com").is_none());
}

/// 访问真实网络，只在手动运行时使用。
#[tokio::test]
#[ignore = "需要访问公网"]
async fn live_lookup() {
    if std::env::var_os("MA_TEST_INTERNET").is_none() {
        return;
    }
    let http = crate::http_client(&crate::client_config().unwrap(), None).unwrap();
    let io = NetworkIo::new(http, false);
    for (address, host) in [
        ("a@gmail.com", "imap.gmail.com"),
        ("a@163.com", "imap.163.com"),
        ("a@foxmail.com", "imap.qq.com"),
        ("a@hotmail.com", "outlook.office365.com"),
        ("a@thunderbird.net", "mail.thunderbird.net"),
    ] {
        let found = discover(&io, address).await;
        println!("{address}: {found:?}");
        if address != "a@thunderbird.net" {
            assert_eq!(found.unwrap().imap.host, host);
        }
    }
}
