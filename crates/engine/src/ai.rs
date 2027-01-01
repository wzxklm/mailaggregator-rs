//! 调用 OpenAI 兼容接口翻译和总结邮件。

use std::time::Duration;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use ma_mail::{
    html::{Sanitized, sanitize},
    mime,
};
use ma_store::{MessageDetail, SealContext, VaultError, settings};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    Engine, EngineError,
    http::{BodyError, read_body},
};

const SETTINGS: &str = "ai";
const API_KEY: &str = "ai_api_key";
const TIMEOUT: Duration = Duration::from_secs(180);
/// 过长的正文会超出模型的处理能力。
const MAX_INPUT: usize = 60_000;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

const TRANSLATE: &str = "You are a professional email translator. Translate the following email \
     into {language}. Preserve the original meaning, tone, and structure. Output the result as \
     GitHub-flavored markdown.";
const SUMMARIZE: &str = "You are a professional email assistant. Summarize the following email \
     in {language}. Highlight the key points, action items, and any deadlines. Output the result \
     as GitHub-flavored markdown.";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiSettings {
    pub base_url: String,
    pub model: String,
    /// 输出语言，例如 `English`、`简体中文`。
    pub language: String,
    /// 为空时使用默认提示词，`{language}` 会替换为输出语言。
    pub translate_prompt: String,
    pub summarize_prompt: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            language: "English".into(),
            translate_prompt: String::new(),
            summarize_prompt: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiTask {
    Translate,
    Summarize,
}

pub struct AiResult {
    /// 已净化的 HTML。
    pub body: Sanitized,
    /// 邮件过长，只处理了开头部分。
    pub truncated: bool,
}

const KEY_CONTEXT: SealContext<'static> = SealContext {
    scope: "settings",
    id: 0,
    field: API_KEY,
};

impl Engine {
    pub async fn ai_settings(&self) -> Result<AiSettings, EngineError> {
        Ok(self
            .shared()
            .db
            .read(|conn| settings::get(conn, SETTINGS))
            .await?)
    }

    pub async fn has_ai_key(&self) -> Result<bool, EngineError> {
        Ok(!self.sealed_key().await?.is_empty())
    }

    /// 保存设置。`key` 为 `None` 时保留原有密钥，为空字符串时清除。
    pub async fn save_ai_settings(
        &self,
        value: AiSettings,
        key: Option<Zeroizing<String>>,
    ) -> Result<(), EngineError> {
        if !value.base_url.trim().is_empty() {
            endpoint(&value.base_url)?;
        }
        let sealed = match key {
            None => None,
            Some(key) if key.trim().is_empty() => Some(String::new()),
            Some(key) => {
                let sealed = self.shared().vault()?.seal(KEY_CONTEXT, key.trim())?;
                Some(BASE64_STANDARD.encode(sealed))
            }
        };
        self.shared()
            .db
            .write(move |txn| {
                settings::put(txn, SETTINGS, &value)?;
                if let Some(sealed) = sealed {
                    settings::put(txn, API_KEY, &sealed)?;
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// 翻译或总结一封邮件。邮件内容会发送到用户配置的服务。
    pub async fn ask_ai(
        &self,
        message: i64,
        task: AiTask,
        language: Option<String>,
    ) -> Result<AiResult, EngineError> {
        let settings = self.ai_settings().await?;
        if settings.base_url.trim().is_empty() || settings.model.trim().is_empty() {
            return Err(EngineError::AiNotConfigured);
        }
        let url = endpoint(&settings.base_url)?;
        let key = self.api_key().await?;
        let (input, truncated) = email_text(&self.load_message(message).await?);
        let body = serde_json::json!({
            "model": settings.model.trim(),
            "stream": false,
            "messages": [
                { "role": "system", "content": prompt(&settings, task, language.as_deref()) },
                { "role": "user", "content": input },
            ],
        });

        let mut request = self
            .shared()
            .http(None)
            .await?
            .post(url)
            .timeout(TIMEOUT)
            .header("content-type", "application/json")
            .body(body.to_string());
        if !key.is_empty() {
            request = request.bearer_auth(key.as_str());
        }
        let network = |err: reqwest::Error| EngineError::AiNetwork(err.without_url());
        let response = request.send().await.map_err(network)?;
        let status = response.status();
        let bytes = read_body(response, MAX_RESPONSE, |_| ())
            .await
            .map_err(|err| match err {
                BodyError::Network(err) => network(err),
                BodyError::TooLarge => EngineError::AiResponse,
            })?;
        if !status.is_success() {
            return Err(EngineError::AiStatus {
                status: status.as_u16(),
                message: error_message(&bytes),
            });
        }
        Ok(AiResult {
            body: markdown(&answer(&bytes)?),
            truncated,
        })
    }

    async fn sealed_key(&self) -> Result<String, EngineError> {
        Ok(self
            .shared()
            .db
            .read(|conn| settings::get(conn, API_KEY))
            .await?)
    }

    async fn api_key(&self) -> Result<Zeroizing<String>, EngineError> {
        let sealed = self.sealed_key().await?;
        if sealed.is_empty() {
            return Ok(Zeroizing::default());
        }
        let sealed = BASE64_STANDARD
            .decode(sealed)
            .map_err(|_| VaultError::Decrypt)?;
        Ok(self.shared().vault()?.unseal(KEY_CONTEXT, &sealed)?)
    }
}

/// 用户可能填写接口的根地址，也可能填写完整地址。
fn endpoint(base: &str) -> Result<Url, EngineError> {
    const PATH: &str = "/chat/completions";
    let base = base.trim().trim_end_matches('/');
    let text = if base.ends_with(PATH) {
        base.to_owned()
    } else {
        format!("{base}{PATH}")
    };
    Url::parse(&text)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
        .ok_or(EngineError::AiAddress)
}

fn prompt(settings: &AiSettings, task: AiTask, language: Option<&str>) -> String {
    let (custom, default) = match task {
        AiTask::Translate => (&settings.translate_prompt, TRANSLATE),
        AiTask::Summarize => (&settings.summarize_prompt, SUMMARIZE),
    };
    let template = if custom.trim().is_empty() {
        default
    } else {
        custom
    };
    let language = [language.unwrap_or_default(), &settings.language, "English"]
        .into_iter()
        .map(str::trim)
        .find(|text| !text.is_empty())
        .unwrap_or_default()
        .to_owned();
    ["{language}", "{Language}", "{LANGUAGE}"]
        .iter()
        .fold(template.to_owned(), |text, key| {
            text.replace(key, &language)
        })
}

fn email_text(detail: &MessageDetail) -> (String, bool) {
    let info = &detail.info;
    let body = detail.body.clone().unwrap_or_default();
    let text = match (body.text, body.html) {
        (Some(text), _) if !text.trim().is_empty() => text,
        (_, Some(html)) => mime::html_text(&html),
        (text, None) => text.unwrap_or_default(),
    };
    let to: Vec<&str> = info.to.iter().map(|c| c.address.as_str()).collect();
    let cut = text.char_indices().nth(MAX_INPUT).map(|(index, _)| index);
    let body = &text[..cut.unwrap_or(text.len())];
    let input = format!(
        "Subject: {}\nFrom: {}\nTo: {}\n\n{body}",
        info.subject,
        info.from.address,
        to.join(", ")
    );
    (input, cut.is_some())
}

fn answer(bytes: &[u8]) -> Result<String, EngineError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| EngineError::AiResponse)?;
    let text = value
        .pointer("/choices/0/message/content")
        .and_then(|content| content.as_str())
        .unwrap_or_default();
    let text = without_reasoning(text).trim();
    if text.is_empty() {
        return Err(EngineError::AiResponse);
    }
    // 有的模型会把整个结果放进代码块。
    let inner = text
        .strip_prefix("```markdown")
        .or_else(|| text.strip_prefix("```md"))
        .and_then(|rest| rest.trim_end().strip_suffix("```"));
    Ok(inner.unwrap_or(text).trim().to_owned())
}

/// 部分推理模型把思考过程写在正文开头。
fn without_reasoning(text: &str) -> &str {
    let text = text.trim_start();
    match text.strip_prefix("<think>") {
        Some(rest) => rest.split_once("</think>").map_or("", |(_, rest)| rest),
        None => text,
    }
}

fn error_message(bytes: &[u8]) -> String {
    let value: Option<serde_json::Value> = serde_json::from_slice(bytes).ok();
    let message = value.as_ref().and_then(|value| {
        ["/error/message", "/message", "/error", "/detail"]
            .iter()
            .find_map(|path| value.pointer(path)?.as_str())
    });
    message
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect()
}

/// 模型的输出可能受邮件内容操纵，与邮件正文一样需要净化。
fn markdown(text: &str) -> Sanitized {
    use pulldown_cmark::{Options, Parser, html::push_html};
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut html = String::new();
    push_html(&mut html, Parser::new_ext(text, options));
    sanitize(&html)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_accepts_base_and_full_address() {
        for base in [
            "https://api.example.com/v1",
            "https://api.example.com/v1/",
            " https://api.example.com/v1/chat/completions ",
        ] {
            assert_eq!(
                endpoint(base).unwrap().as_str(),
                "https://api.example.com/v1/chat/completions"
            );
        }
        for base in ["", "api.example.com", "ftp://x/v1", "file:///etc"] {
            assert!(endpoint(base).is_err(), "{base}");
        }
    }

    #[test]
    fn prompts_fall_back_to_defaults() {
        let mut settings = AiSettings::default();
        assert!(prompt(&settings, AiTask::Translate, None).contains("into English"));
        settings.summarize_prompt = "用{Language}总结".into();
        settings.language = "简体中文".into();
        assert_eq!(prompt(&settings, AiTask::Summarize, None), "用简体中文总结");
        assert_eq!(
            prompt(&settings, AiTask::Summarize, Some("日本語")),
            "用日本語总结"
        );
    }

    #[test]
    fn answers_are_extracted_and_sanitized() {
        let body = serde_json::json!({"choices": [{"message": {"content":
            "<think>想</think>\n```markdown\n# 标题\n\n| a | b |\n|---|---|\n| 1 | 2 |\n<script>x</script>\n```"}}]});
        let text = answer(body.to_string().as_bytes()).unwrap();
        assert!(text.starts_with("# 标题"));
        let html = markdown(&text).html;
        assert!(
            html.contains("<h1>标题</h1>") && html.contains("<table>"),
            "{html}"
        );
        assert!(!html.contains("script"));

        for bad in [
            "",
            "{}",
            r#"{"choices":[]}"#,
            r#"{"choices":[{"message":{"content":""}}]}"#,
        ] {
            assert!(matches!(
                answer(bad.as_bytes()),
                Err(EngineError::AiResponse)
            ));
        }
        assert_eq!(
            error_message(br#"{"error":{"message":"bad key"}}"#),
            "bad key"
        );
        assert_eq!(error_message(b"<html>"), "");
    }
}
