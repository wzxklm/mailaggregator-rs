use std::time::Duration;

use hickory_resolver::{
    TokioResolver,
    proto::rr::{RData, RecordType},
};
use tokio::time::timeout;

use super::{DiscoveryIo, Srv};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_XML: usize = 256 * 1024;

/// 真实网络。`http` 应当带有账号的代理设置。
pub struct NetworkIo {
    http: reqwest::Client,
    resolver: Option<TokioResolver>,
}

impl NetworkIo {
    /// 使用代理时不做 DNS 查询，因为查询会绕过代理暴露邮箱域名。
    pub fn new(http: reqwest::Client, behind_proxy: bool) -> Self {
        let resolver = if behind_proxy {
            None
        } else {
            TokioResolver::builder_tokio()
                .and_then(|builder| builder.build())
                .ok()
        };
        Self { http, resolver }
    }

    async fn lookup(&self, name: &str, kind: RecordType) -> Vec<RData> {
        let Some(resolver) = &self.resolver else {
            return Vec::new();
        };
        match timeout(TIMEOUT, resolver.lookup(name, kind)).await {
            Ok(Ok(lookup)) => lookup
                .answers()
                .iter()
                .map(|record| record.data.clone())
                .collect(),
            _ => Vec::new(),
        }
    }
}

impl DiscoveryIo for NetworkIo {
    async fn get(&self, url: String) -> Option<String> {
        let secure = url.starts_with("https://");
        let fetch = async {
            let mut response = self.http.get(&url).send().await.ok()?;
            // 从 https 跳转到 http 会失去完整性保护。
            if !response.status().is_success() || (secure && response.url().scheme() != "https") {
                return None;
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.ok()? {
                if body.len() + chunk.len() > MAX_XML {
                    return None;
                }
                body.extend_from_slice(&chunk);
            }
            String::from_utf8(body).ok()
        };
        timeout(TIMEOUT, fetch).await.ok()?
    }

    async fn mx(&self, domain: &str) -> Vec<String> {
        let mut records: Vec<(u16, String)> = self
            .lookup(&format!("{domain}."), RecordType::MX)
            .await
            .into_iter()
            .filter_map(|data| match data {
                RData::MX(mx) => Some((mx.preference, mx.exchange.to_ascii())),
                _ => None,
            })
            .collect();
        records.sort();
        records.into_iter().map(|(_, host)| host).collect()
    }

    async fn srv(&self, name: String) -> Vec<Srv> {
        self.lookup(&name, RecordType::SRV)
            .await
            .into_iter()
            .filter_map(|data| match data {
                RData::SRV(srv) => Some(Srv {
                    priority: srv.priority,
                    weight: srv.weight,
                    host: srv.target.to_ascii(),
                    port: srv.port,
                }),
                _ => None,
            })
            .collect()
    }
}
