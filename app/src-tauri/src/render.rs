//! 把净化后的正文发布给 `mailview` 协议。

use std::collections::HashMap;

use ma_engine::base64::{Engine as _, prelude::BASE64_STANDARD};
use ma_engine::{
    image_type,
    ma_mail::html::{Resource, Sanitized},
    ma_store::AttachmentInfo,
};

use crate::mailview::{
    Document, Image, Mailview, Source, document_url, image_url, link_url, new_token,
};

/// 网页格式的邮件几乎都按白底设计，因此固定使用浅色。
const HTML_STYLE: &str = "html{color-scheme:light;background:#fff;color:#1c2127}";
/// 纯文本和 AI 结果跟随系统的深浅色。
const TEXT_STYLE: &str = "html{color-scheme:light dark}\
    @media(prefers-color-scheme:dark){html{background:#1d2126;color:#e6e9ed}a{color:#84a9ff}}";
const BASE_STYLE: &str = "body{margin:16px;font:14px/1.6 system-ui,'Segoe UI','PingFang SC',\
    'Microsoft YaHei','Noto Sans CJK SC',sans-serif;overflow-wrap:anywhere}\
    img{max-width:100%;height:auto}table{border-collapse:collapse}\
    blockquote{margin:0 0 0 .8ex;padding-left:1ex;border-left:2px solid #8886}";
/// AI 结果里的表格没有自带样式。
const MARKDOWN_STYLE: &str =
    "td,th{border:1px solid #8886;padding:4px 8px}pre{overflow:auto}h1{font-size:1.4em}";

pub struct Options<'a> {
    pub account: i64,
    pub attachments: &'a [AttachmentInfo],
    pub remote_images: bool,
    pub kind: Kind,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Kind {
    Html,
    Text,
    Markdown,
}

/// 发布正文并返回供 iframe 加载的地址。
pub fn publish(view: &Mailview, body: &Sanitized, options: &Options<'_>) -> String {
    let id = new_token();
    let mut images = HashMap::new();
    let mut links = HashMap::new();
    let html = body.resolve(|_, resource| {
        let source = match resource {
            Resource::Link(url) => {
                let token = new_token();
                let address = link_url(&id, &token);
                links.insert(token, url.clone());
                return Some(address);
            }
            Resource::Embedded(cid) => Source::Embedded(
                options
                    .attachments
                    .iter()
                    .find(|a| a.content_id.as_deref() == Some(cid))?
                    .id,
            ),
            Resource::Remote(url) if options.remote_images => Source::Remote {
                account: options.account,
                url: url.clone(),
            },
            Resource::Remote(_) => return None,
            Resource::Data(data) => Source::Ready(decode_data(data)?),
        };
        let token = new_token();
        let address = image_url(&id, &token);
        images.insert(token, source);
        Some(address)
    });
    let style = match options.kind {
        Kind::Html => [HTML_STYLE, ""],
        Kind::Text => [TEXT_STYLE, ""],
        Kind::Markdown => [TEXT_STYLE, MARKDOWN_STYLE],
    }
    .concat();
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <style>{style}{BASE_STYLE}</style>{html}"
    );
    view.publish(
        id.clone(),
        Document {
            html,
            images,
            links,
        },
    );
    document_url(&id)
}

fn decode_data(url: &str) -> Option<Image> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    if !head.ends_with(";base64") {
        return None;
    }
    let data: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = BASE64_STANDARD.decode(data).ok()?;
    Some(Image {
        content_type: image_type(&bytes)?,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use ma_engine::ma_mail::html::sanitize;
    use tauri::http::Request;

    use super::*;
    use crate::mailview::{Access, Reply};

    fn render(html: &str, remote_images: bool) -> String {
        let view = Mailview::default();
        let options = Options {
            account: 1,
            attachments: &[],
            remote_images,
            kind: Kind::Html,
        };
        let url = publish(&view, &sanitize(html), &options);
        let request = Request::get(url).body(Vec::new()).unwrap();
        let (Access::Document, Reply::Now(response)) = view.handle(&request) else {
            panic!("没有返回正文");
        };
        String::from_utf8(response.into_body()).unwrap()
    }

    #[test]
    fn remote_images_load_only_when_allowed() {
        let mail = "<img src=\"https://t.example/p.png\"><a href=\"https://x.example/\">x</a>";
        let blocked = render(mail, false);
        let allowed = render(mail, true);
        for html in [&blocked, &allowed] {
            assert!(
                !html.contains("example"),
                "真实地址不应出现在正文中：{html}"
            );
            assert!(html.contains("/open/"));
        }
        assert!(!blocked.contains("/img/"));
        assert!(allowed.contains("/img/"));
    }

    #[test]
    fn inline_data_must_be_an_image() {
        assert!(decode_data("data:image/gif;base64,R0lGODlhAQABAAAAACw=").is_some());
        assert!(decode_data("data:image/png;base64,PHN2Zz4=").is_none());
        assert!(decode_data("data:text/html,<script>").is_none());
    }
}
