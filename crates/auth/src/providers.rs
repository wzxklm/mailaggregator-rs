use std::collections::BTreeMap;

use serde::Deserialize;
use thiserror::Error;

const BUILT_IN: &str = include_str!("../providers.json");

#[derive(Debug, Error)]
pub enum ProvidersError {
    #[error("OAuth 提供商配置无效")]
    Invalid(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Desktop,
    Android,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "android") {
            Self::Android
        } else {
            Self::Desktop
        }
    }
}

/// 授权完成后浏览器如何回到应用。
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Redirect {
    /// 本机临时监听端口。主机名必须与服务商登记的一致：
    /// Microsoft 只对 `localhost` 忽略端口，Google 推荐 `127.0.0.1`。
    Loopback { host: String, path: String },
}

#[derive(Clone, Deserialize)]
pub struct ClientConfig {
    pub platforms: Vec<Platform>,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    pub redirect: Redirect,
}

#[derive(Clone, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub extra_auth_params: BTreeMap<String, String>,
    /// 该服务商是否也能用应用专用密码登录。
    pub app_password: bool,
    pub clients: Vec<ClientConfig>,
}

impl Provider {
    pub fn client(&self, platform: Platform) -> Option<&ClientConfig> {
        self.clients
            .iter()
            .find(|client| client.platforms.contains(&platform))
    }
}

#[derive(Clone)]
pub struct Providers(Vec<Provider>);

impl Providers {
    pub fn built_in() -> Result<Self, ProvidersError> {
        Self::from_json(BUILT_IN)
    }

    pub fn from_json(json: &str) -> Result<Self, ProvidersError> {
        Ok(Self(serde_json::from_str(json)?))
    }

    pub fn by_id(&self, id: &str) -> Option<&Provider> {
        self.0.iter().find(|p| p.id == id)
    }

    /// 按 IMAP/SMTP 主机名匹配，只接受完全一致，
    /// 以免把令牌发给名称相似的服务器。
    pub fn by_host(&self, host: &str) -> Option<&Provider> {
        let host = host.trim_end_matches('.');
        self.0
            .iter()
            .find(|p| p.hosts.iter().any(|h| h.eq_ignore_ascii_case(host)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_configuration_is_valid() {
        let providers = Providers::built_in().unwrap();
        for provider in &providers.0 {
            assert!(provider.authorization_endpoint.starts_with("https://"));
            assert!(provider.token_endpoint.starts_with("https://"));
            for platform in [Platform::Desktop, Platform::Android] {
                assert!(provider.client(platform).is_some(), "{}", provider.id);
            }
        }
    }

    #[test]
    fn host_lookup_is_exact_and_case_insensitive() {
        let providers = Providers::built_in().unwrap();
        assert_eq!(providers.by_host("IMAP.Gmail.com").unwrap().id, "google");
        assert_eq!(
            providers.by_host("outlook.office365.com").unwrap().id,
            "microsoft"
        );
        assert!(providers.by_host("imap.gmail.com.evil.example").is_none());
        assert!(providers.by_host("evil-imap.gmail.com").is_none());
        // Yahoo/AOL 的回调无法使用，只提供应用专用密码。
        assert!(providers.by_host("imap.mail.yahoo.com").is_none());
    }
}
