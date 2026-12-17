//! 根据邮箱地址查找服务器设置。

mod autoconfig;
mod io;
mod presets;

use std::{future::Future, time::Duration};

use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::Serialize;

use crate::{Endpoint, Security};

pub use io::NetworkIo;

/// 已有可用结果后，再等待更可信来源的时间。
const GRACE: Duration = Duration::from_millis(1500);
const ISPDB: &str = "https://autoconfig.thunderbird.net/v1.1/";

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub imap: Endpoint,
    pub smtp: Option<Endpoint>,
    pub user: String,
    /// 来源可能被网络上的第三方篡改，必须先让用户核对服务器地址，
    /// 才能把密码发过去。
    pub needs_confirmation: bool,
}

#[derive(Clone, Debug)]
pub struct Srv {
    pub priority: u16,
    pub weight: u16,
    pub host: String,
    pub port: u16,
}

/// 自动发现所需的网络操作，便于测试时替换。
pub trait DiscoveryIo: Sync {
    fn get(&self, url: String) -> impl Future<Output = Option<String>> + Send;
    /// 按优先级排序的 MX 主机名。
    fn mx(&self, domain: &str) -> impl Future<Output = Vec<String>> + Send;
    fn srv(&self, name: String) -> impl Future<Output = Vec<Srv>> + Send;
}

/// 拆分邮箱地址。国际化域名转换为 ASCII 形式。
pub fn split_address(address: &str) -> Option<(String, String)> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    let url::Host::Domain(domain) = url::Host::parse(domain).ok()? else {
        return None;
    };
    let valid = !local.is_empty()
        && !local.contains(|c: char| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && !domain.ends_with('.');
    valid.then(|| (local.to_owned(), domain))
}

pub async fn discover(io: &impl DiscoveryIo, address: &str) -> Option<Discovered> {
    let (local, domain) = split_address(address)?;
    let full = format!("{local}@{domain}");
    let preset = |(imap, smtp): (Endpoint, Endpoint)| Discovered {
        imap,
        smtp: Some(smtp),
        user: full.clone(),
        needs_confirmation: false,
    };

    if let Some(found) = presets::by_domain(&domain) {
        return Some(preset(found));
    }
    if let Some(found) = autoconfig(io, &local, &domain, &domain).await {
        return Some(found);
    }

    let mx = io.mx(&domain).await;
    let mx: Vec<String> = mx
        .iter()
        .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        .collect();
    if let Some(found) = mx.iter().find_map(|host| presets::by_mx(host)) {
        return Some(preset(found));
    }
    if let Some(base) = mx.first().and_then(|host| psl::domain_str(host))
        && base != domain
        && let Some(found) = autoconfig(io, &local, &domain, base).await
    {
        return Some(found);
    }

    service_records(io, &full, &domain).await
}

/// 并行查询 `lookup` 域名的各个配置来源，并按可信程度选择结果。
async fn autoconfig(
    io: &impl DiscoveryIo,
    local: &str,
    domain: &str,
    lookup: &str,
) -> Option<Discovered> {
    let own = format!("autoconfig.{lookup}/mail/config-v1.1.xml");
    let well_known = format!("{lookup}/.well-known/autoconfig/mail/config-v1.1.xml");
    // MX 指向的域名来自未经验证的 DNS：第三方自己提供的配置需要确认，
    // 公共数据库只收录已知服务商，可以直接采用。
    let derived = lookup != domain;
    let sources = [
        (format!("https://{own}"), derived),
        (format!("https://{well_known}"), derived),
        (format!("{ISPDB}{lookup}"), false),
        (format!("http://{own}"), true),
        (format!("http://{well_known}"), true),
    ];
    let count = sources.len();

    let mut pending: FuturesUnordered<_> = sources
        .into_iter()
        .enumerate()
        .map(|(rank, (url, needs_confirmation))| async move {
            let found = io
                .get(url)
                .await
                .and_then(|xml| autoconfig::parse(&xml, local, domain))
                .map(|config| Discovered {
                    imap: config.imap,
                    smtp: config.smtp,
                    user: config.imap_user,
                    needs_confirmation,
                });
            (rank, found)
        })
        .collect();

    let mut results: Vec<Option<Option<Discovered>>> = vec![None; count];
    let mut deadline = None;
    loop {
        // 排在前面的来源都有结论后即可确定。
        let decided = results.iter().take_while(|r| r.is_some()).flatten();
        if let Some(best) = decided.flatten().next() {
            return Some(best.clone());
        }
        let next = async {
            match deadline {
                Some(at) => tokio::time::timeout_at(at, pending.next()).await.ok()?,
                None => pending.next().await,
            }
        };
        let Some((rank, found)) = next.await else {
            return results.into_iter().flatten().flatten().next();
        };
        // 只有不需要确认的结果才开始倒计时，避免明文来源抢先胜出。
        if deadline.is_none() && found.as_ref().is_some_and(|f| !f.needs_confirmation) {
            deadline = Some(tokio::time::Instant::now() + GRACE);
        }
        results[rank] = Some(found);
    }
}

/// RFC 6186 / RFC 8314 的 SRV 记录。
async fn service_records(io: &impl DiscoveryIo, user: &str, domain: &str) -> Option<Discovered> {
    let query = |service: &str| io.srv(format!("_{service}._tcp.{domain}."));
    let (imaps, imap, submissions, submission) = tokio::join!(
        query("imaps"),
        query("imap"),
        query("submissions"),
        query("submission")
    );
    let imap = best(imaps, Security::Tls).or_else(|| best(imap, Security::StartTls))?;
    let smtp = best(submissions, Security::Tls).or_else(|| best(submission, Security::StartTls));
    // SRV 记录可以指向任意主机，只有目标与邮箱同属一个域时才可直接采用。
    let same_domain = |endpoint: &Endpoint| {
        psl::domain_str(&endpoint.host).is_some_and(|base| Some(base) == psl::domain_str(domain))
    };
    let needs_confirmation = !(same_domain(&imap) && smtp.as_ref().is_none_or(same_domain));
    Some(Discovered {
        imap,
        smtp,
        user: user.to_owned(),
        needs_confirmation,
    })
}

fn best(mut records: Vec<Srv>, security: Security) -> Option<Endpoint> {
    records.sort_by_key(|r| (r.priority, std::cmp::Reverse(r.weight)));
    let record = records.into_iter().next()?;
    // 目标为 "." 表示明确不提供该服务。
    let host = record.host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty() && record.port != 0).then_some(Endpoint {
        host,
        port: record.port,
        security,
    })
}

#[cfg(test)]
mod tests;
