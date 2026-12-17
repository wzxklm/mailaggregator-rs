use std::{
    fmt,
    time::{Duration, SystemTime},
};

use serde::Deserialize;
use thiserror::Error;
use zeroize::Zeroizing;

use crate::{
    flow::AuthorizationCode,
    providers::{ClientConfig, Provider},
};

/// 提前刷新的余量，抵消时钟偏差和网络延迟。
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const DEFAULT_LIFETIME: u64 = 3600;

#[derive(Debug, Error)]
pub enum TokenError {
    /// 授权已失效，只有重新登录才能恢复。
    #[error("授权已失效，需要重新登录（{0}）")]
    ReauthRequired(String),
    /// 网络或服务器故障，稍后重试即可，不代表授权失效。
    #[error("暂时无法获取令牌：{0}")]
    Transient(String),
    #[error("服务器拒绝了令牌请求：{0}")]
    Rejected(String),
    #[error("令牌响应无法识别")]
    Malformed,
}

pub struct TokenSet {
    pub access_token: Zeroizing<String>,
    /// 服务商可能在刷新时轮换该值；为空时应沿用旧值。
    pub refresh_token: Option<Zeroizing<String>>,
    pub expires_at: SystemTime,
}

impl TokenSet {
    pub fn needs_refresh(expires_at: SystemTime, now: SystemTime) -> bool {
        expires_at <= now + EXPIRY_MARGIN
    }
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Zeroizing<String>,
    refresh_token: Option<Zeroizing<String>>,
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
struct ErrorResponse {
    error: String,
}

/// 与令牌端点通信。传入的 HTTP 客户端应带有该账号的代理设置。
#[derive(Clone)]
pub struct TokenClient {
    http: reqwest::Client,
}

impl TokenClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self { http }
    }

    pub async fn exchange(
        &self,
        provider: &Provider,
        client: &ClientConfig,
        code: &AuthorizationCode,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<TokenSet, TokenError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code.0.as_str()),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ];
        self.request(provider, client, &form).await
    }

    pub async fn refresh(
        &self,
        provider: &Provider,
        client: &ClientConfig,
        refresh_token: &str,
    ) -> Result<TokenSet, TokenError> {
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ];
        self.request(provider, client, &form).await
    }

    async fn request(
        &self,
        provider: &Provider,
        client: &ClientConfig,
        form: &[(&str, &str)],
    ) -> Result<TokenSet, TokenError> {
        let body = encode_form(client, form);
        let started = SystemTime::now();
        let response = self
            .http
            .post(&provider.token_endpoint)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(body)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|err| TokenError::Transient(err.without_url().to_string()))?;
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map(|bytes| Zeroizing::new(bytes.to_vec()))
            .map_err(|err| TokenError::Transient(err.without_url().to_string()))?;
        parse(status, &bytes, started)
    }
}

fn encode_form(client: &ClientConfig, form: &[(&str, &str)]) -> String {
    let mut body = url::form_urlencoded::Serializer::new(String::new());
    body.extend_pairs(form)
        .append_pair("client_id", &client.client_id);
    if let Some(secret) = &client.client_secret {
        body.append_pair("client_secret", secret);
    }
    body.finish()
}

/// 只根据规范定义的 `error` 字段分类。响应正文可能含有令牌，不写日志。
fn parse(status: u16, body: &[u8], now: SystemTime) -> Result<TokenSet, TokenError> {
    if (200..300).contains(&status) {
        let response: TokenResponse =
            serde_json::from_slice(body).map_err(|_| TokenError::Malformed)?;
        let lifetime = Duration::from_secs(response.expires_in.unwrap_or(DEFAULT_LIFETIME));
        return Ok(TokenSet {
            access_token: response.access_token,
            refresh_token: response.refresh_token.filter(|token| !token.is_empty()),
            expires_at: now + lifetime,
        });
    }
    if status >= 500 || status == 429 || status == 408 {
        return Err(TokenError::Transient(format!("HTTP {status}")));
    }
    match serde_json::from_slice::<ErrorResponse>(body) {
        Ok(response) => match response.error.as_str() {
            "invalid_grant" | "interaction_required" | "consent_required" | "login_required" => {
                Err(TokenError::ReauthRequired(response.error))
            }
            "temporarily_unavailable" | "server_error" => {
                Err(TokenError::Transient(response.error))
            }
            _ => Err(TokenError::Rejected(response.error)),
        },
        Err(_) => Err(TokenError::Rejected(format!("HTTP {status}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: SystemTime = SystemTime::UNIX_EPOCH;

    #[test]
    fn success_with_and_without_rotation() {
        let body = br#"{"access_token":"a","refresh_token":"r","expires_in":100}"#;
        let tokens = parse(200, body, NOW).unwrap();
        assert_eq!(*tokens.access_token, "a");
        assert_eq!(**tokens.refresh_token.as_ref().unwrap(), "r");
        assert_eq!(tokens.expires_at, NOW + Duration::from_secs(100));

        let tokens = parse(200, br#"{"access_token":"a"}"#, NOW).unwrap();
        assert!(tokens.refresh_token.is_none());
        assert_eq!(tokens.expires_at, NOW + Duration::from_secs(3600));
    }

    #[test]
    fn only_permanent_errors_require_login() {
        let err = parse(400, br#"{"error":"invalid_grant"}"#, NOW).unwrap_err();
        assert!(matches!(err, TokenError::ReauthRequired(_)));
        for status in [500, 502, 503, 429] {
            let err = parse(status, b"invalid_grant", NOW).unwrap_err();
            assert!(matches!(err, TokenError::Transient(_)), "{status}");
        }
        let err = parse(400, br#"{"error":"invalid_client"}"#, NOW).unwrap_err();
        assert!(matches!(err, TokenError::Rejected(_)));
        // 描述文字中提到 invalid_grant 不能当成授权失效。
        let body = br#"{"error":"invalid_request","error_description":"not invalid_grant"}"#;
        let err = parse(400, body, NOW).unwrap_err();
        assert!(matches!(err, TokenError::Rejected(_)));
    }

    #[test]
    fn refreshes_shortly_before_expiry() {
        let expires = NOW + Duration::from_secs(1000);
        assert!(!TokenSet::needs_refresh(
            expires,
            NOW + Duration::from_secs(900)
        ));
        assert!(TokenSet::needs_refresh(
            expires,
            NOW + Duration::from_secs(940)
        ));
    }

    #[test]
    fn debug_output_hides_tokens() {
        let tokens = parse(200, br#"{"access_token":"top-secret"}"#, NOW).unwrap();
        assert!(!format!("{tokens:?}").contains("top-secret"));
    }
}
