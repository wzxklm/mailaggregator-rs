//! 邮件正文的隔离显示。
//!
//! 正文通过独立的 `mailview` 协议加载到没有任何权限的 iframe 中。
//! 图片与链接都被替换为随机令牌，正文本身无法访问网络或应用接口。

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, MutexGuard, PoisonError},
};

use rand::{Rng, distr::Alphanumeric};
use tauri::{
    Url,
    http::{Method, Request, Response, StatusCode, header},
};

pub const SCHEME: &str = "mailview";
const MAX_DOCUMENTS: usize = 16;

/// Windows 和 Android 的 WebView 不支持自定义协议，由 Tauri 映射为 http 主机名。
const ORIGIN: &str = if cfg!(any(windows, target_os = "android")) {
    "http://mailview.localhost"
} else {
    "mailview://localhost"
};

#[derive(Default)]
pub struct Document {
    pub html: String,
    pub images: HashMap<String, Source>,
    pub links: HashMap<String, Url>,
}

#[derive(Clone)]
pub struct Image {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// 图片从哪里取得。除自检外都在正文请求时才加载。
#[derive(Clone)]
pub enum Source {
    Ready(Image),
    /// 邮件的内嵌附件。
    Embedded(i64),
    /// 用户已允许加载的远程图片。
    Remote {
        account: i64,
        url: Url,
    },
}

pub enum Reply {
    Now(Response<Vec<u8>>),
    Load(Source),
}

/// 一次请求的含义，供调用者处理副作用和自检记录。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Access {
    Document,
    Image,
    /// 用户点击了链接，应交给系统浏览器打开。
    Open(Url),
    Denied(String),
}

/// 当前可显示的正文。只保留最近的若干封，避免占用内存。
#[derive(Default)]
pub struct Mailview {
    documents: Mutex<VecDeque<(String, Document)>>,
}

pub fn new_token() -> String {
    rand::rng()
        .sample_iter(Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}

pub fn image_url(id: &str, token: &str) -> String {
    format!("{ORIGIN}/{id}/img/{token}")
}

pub fn link_url(id: &str, token: &str) -> String {
    format!("{ORIGIN}/{id}/open/{token}")
}

pub fn document_url(id: &str) -> String {
    format!("{ORIGIN}/{id}")
}

impl Mailview {
    pub fn publish(&self, id: String, document: Document) {
        let mut documents = self.lock();
        documents.retain(|(existing, _)| *existing != id);
        documents.push_back((id, document));
        while documents.len() > MAX_DOCUMENTS {
            documents.pop_front();
        }
    }

    pub fn handle(&self, request: &Request<Vec<u8>>) -> (Access, Reply) {
        let path = request.uri().path().to_owned();
        match self.answer(request, &path) {
            Some(answer) => answer,
            None => (Access::Denied(path), Reply::Now(not_found())),
        }
    }

    fn answer(&self, request: &Request<Vec<u8>>, path: &str) -> Option<(Access, Reply)> {
        if request.method() != Method::GET {
            return None;
        }
        let documents = self.lock();
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let (_, document) = documents
            .iter()
            .find(|(id, _)| Some(&id.as_str()) == parts.first())?;
        Some(match parts[1..] {
            [] => {
                let body = document.html.clone().into_bytes();
                let response = respond(StatusCode::OK, "text/html; charset=utf-8", body);
                (Access::Document, Reply::Now(response))
            }
            ["img", token] => {
                let reply = match document.images.get(token)? {
                    Source::Ready(image) => {
                        Reply::Now(image_response(image.content_type, image.bytes.clone()))
                    }
                    source => Reply::Load(source.clone()),
                };
                (Access::Image, reply)
            }
            ["open", token] => {
                // 204 让 iframe 停留在当前正文，不发生跳转。
                let url = document.links.get(token)?.clone();
                let response = respond(StatusCode::NO_CONTENT, "text/plain", Vec::new());
                (Access::Open(url), Reply::Now(response))
            }
            _ => return None,
        })
    }

    /// 查找链接令牌对应的真实地址，用于在导航发生前拦截。
    pub fn link_target(&self, url: &Url) -> Option<Url> {
        let mut parts = url.path_segments()?;
        let (id, kind, token) = (parts.next()?, parts.next()?, parts.next()?);
        if kind != "open" || parts.next().is_some() {
            return None;
        }
        let documents = self.lock();
        let (_, document) = documents.iter().find(|(existing, _)| existing == id)?;
        document.links.get(token).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<(String, Document)>> {
        self.documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn is_mailview_url(url: &Url) -> bool {
    url.scheme() == SCHEME || url.host_str() == Some("mailview.localhost")
}

pub fn image_response(content_type: &str, bytes: Vec<u8>) -> Response<Vec<u8>> {
    respond(StatusCode::OK, content_type, bytes)
}

pub fn not_found() -> Response<Vec<u8>> {
    respond(StatusCode::NOT_FOUND, "text/plain", Vec::new())
}

pub fn forbidden() -> Response<Vec<u8>> {
    respond(StatusCode::FORBIDDEN, "text/plain", Vec::new())
}

fn respond(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    // `sandbox` 写在响应头里，即使 iframe 属性被误改也仍然生效。
    let csp = format!(
        "default-src 'none'; img-src {ORIGIN}; style-src 'unsafe-inline'; \
         form-action 'none'; base-uri 'none'; sandbox"
    );
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, content_type),
        (header::CONTENT_SECURITY_POLICY, csp.as_str()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        if let Ok(value) = value.parse() {
            headers.insert(name, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(view: &Mailview, url: &str) -> (Access, Response<Vec<u8>>) {
        let (access, reply) = view.handle(&Request::get(url).body(Vec::new()).unwrap());
        match reply {
            Reply::Now(response) => (access, response),
            Reply::Load(_) => panic!("不应触发加载"),
        }
    }

    fn sample() -> Mailview {
        let view = Mailview::default();
        let mut document = Document {
            html: "<p>hi</p>".into(),
            ..Default::default()
        };
        document
            .links
            .insert("t1".into(), "https://example.com/a".parse().unwrap());
        view.publish("doc".into(), document);
        view
    }

    #[test]
    fn document_has_strict_policy() {
        let (access, response) = get(&sample(), &document_url("doc"));
        assert_eq!(access, Access::Document);
        let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.ends_with("; sandbox"), "不允许出现任何 sandbox 例外");
        assert!(!csp.contains("script-src"));
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }

    #[test]
    fn links_resolve_only_by_token() {
        let view = sample();
        let (access, response) = get(&view, &link_url("doc", "t1"));
        assert!(matches!(access, Access::Open(url) if url.as_str() == "https://example.com/a"));
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        for url in [
            link_url("doc", "nope"),
            link_url("other", "t1"),
            format!("{}/extra", link_url("doc", "t1")),
            image_url("doc", "t1"),
            format!("{ORIGIN}/"),
        ] {
            let (access, response) = get(&view, &url);
            assert!(matches!(access, Access::Denied(_)), "{url}");
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert!(
            view.link_target(&link_url("doc", "t1").parse().unwrap())
                .is_some()
        );
        assert!(
            view.link_target(&link_url("doc", "t2").parse().unwrap())
                .is_none()
        );
        assert!(
            view.link_target(&document_url("doc").parse().unwrap())
                .is_none()
        );
    }

    #[test]
    fn old_documents_are_dropped() {
        let view = sample();
        for i in 0..MAX_DOCUMENTS {
            view.publish(format!("d{i}"), Document::default());
        }
        assert!(matches!(
            get(&view, &document_url("doc")).0,
            Access::Denied(_)
        ));
    }

    #[test]
    fn frontend_iframes_never_relax_the_sandbox() {
        for source in [
            include_str!("../../src/lib/SelfTest.svelte"),
            include_str!("../../src/lib/MailFrame.svelte"),
        ] {
            assert_eq!(source.matches("<iframe").count(), 1);
            assert!(source.contains("sandbox=\"\""));
            assert!(!source.contains("allow-"));
        }
    }
}
