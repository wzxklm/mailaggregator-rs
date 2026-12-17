//! 邮件 HTML 的净化。
//!
//! 输出只包含静态内容：脚本、表单、外部样式一律去除，
//! 所有图片和链接地址都替换为编号，由调用者决定如何映射。

use std::{
    borrow::Cow,
    collections::HashSet,
    sync::{Arc, Mutex, PoisonError},
};

use ammonia::{Builder, UrlRelative};
use linkify::{LinkFinder, LinkKind};
use url::Url;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Resource {
    /// 邮件自带的图片，值为 Content-ID。
    Embedded(String),
    /// 远程图片，默认不加载。
    Remote(Url),
    /// 用 `data:` 直接写在正文里的图片。
    Data(String),
    /// 可以点击的链接。
    Link(Url),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Sanitized {
    /// 其中的图片和链接地址形如 `ma-resource:3`，对应 `resources[3]`。
    pub html: String,
    pub resources: Vec<Resource>,
}

const PLACEHOLDER: &str = "ma-resource:";

impl Sanitized {
    pub fn has_remote_images(&self) -> bool {
        self.resources
            .iter()
            .any(|resource| matches!(resource, Resource::Remote(_)))
    }

    /// 把编号替换为实际地址。返回 `None` 时留空，图片不显示，链接不可点击。
    pub fn resolve(&self, mut address: impl FnMut(usize, &Resource) -> Option<String>) -> String {
        let mut out = String::with_capacity(self.html.len());
        let mut rest = self.html.as_str();
        // 编号只出现在净化时由我们写入的属性里，前面必然是引号。
        while let Some(position) = rest.find(PLACEHOLDER) {
            let (before, after) = rest.split_at(position);
            out.push_str(before);
            let after = &after[PLACEHOLDER.len()..];
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let (number, tail) = after.split_at(digits);
            let resource = number
                .parse()
                .ok()
                .filter(|_| before.ends_with('"') && tail.starts_with('"'))
                .and_then(|index: usize| Some((index, self.resources.get(index)?)));
            match resource {
                Some((index, resource)) => {
                    if let Some(address) = address(index, resource) {
                        out.push_str(&escape(&address));
                    }
                }
                None => {
                    out.push_str(PLACEHOLDER);
                    out.push_str(number);
                }
            }
            rest = tail;
        }
        out.push_str(rest);
        out
    }
}

/// 净化用于显示的 HTML。正文会放进隔离的 iframe，因此保留 `<style>`。
pub fn sanitize(html: &str) -> Sanitized {
    run(html, true)
}

/// 净化用于引用到新邮件里的 HTML。没有 iframe 隔离，去掉 `<style>`，
/// 避免影响新写的内容。链接和图片保持原样。
pub fn sanitize_quote(html: &str) -> String {
    let sanitized = run(html, false);
    sanitized.resolve(|_, resource| {
        Some(match resource {
            Resource::Embedded(id) => format!("cid:{id}"),
            Resource::Remote(url) | Resource::Link(url) => url.to_string(),
            Resource::Data(data) => data.clone(),
        })
    })
}

/// 把纯文本转换为可显示的 HTML，网址变为链接。
pub fn from_text(text: &str) -> Sanitized {
    let mut out = String::with_capacity(text.len() + 64);
    let mut resources = Vec::new();
    out.push_str("<div style=\"white-space:pre-wrap;overflow-wrap:anywhere\">");
    let mut finder = LinkFinder::new();
    // 中文常紧跟在网址后面，不能算作网址的一部分。
    finder.url_can_be_iri(false);
    for span in finder.spans(text) {
        let shown = escape(span.as_str());
        let target = match span.kind() {
            Some(LinkKind::Url) => span.as_str().parse().ok(),
            Some(LinkKind::Email) => format!("mailto:{}", span.as_str()).parse().ok(),
            _ => None,
        };
        match target.filter(is_openable) {
            Some(url) => {
                out.push_str(&format!(
                    "<a href=\"{PLACEHOLDER}{}\">{shown}</a>",
                    resources.len()
                ));
                resources.push(Resource::Link(url));
            }
            None => out.push_str(&shown),
        }
    }
    out.push_str("</div>");
    // 原文可能恰好含有编号格式的文字；它不在引号内，替换时不会受影响。
    Sanitized {
        html: out,
        resources,
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// 可以交给系统打开的链接。其他协议可能启动本机程序。
fn is_openable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "mailto")
}

fn run(html: &str, for_display: bool) -> Sanitized {
    let resources = Arc::new(Mutex::new(Vec::new()));
    let collected = resources.clone();
    let mut builder = Builder::default();
    builder
        .add_tags(["font", "center", "big", "u", "s", "tt"])
        .add_generic_attributes([
            "style", "align", "valign", "bgcolor", "width", "height", "dir", "class",
        ])
        .add_tag_attributes("font", ["color", "face", "size"])
        .add_tag_attributes("table", ["border", "cellpadding", "cellspacing"])
        .add_tag_attributes("td", ["nowrap"])
        .add_tag_attributes("img", ["border"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        .url_relative(UrlRelative::Deny)
        .link_rel(None)
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            let resource = match (element, attribute) {
                ("img", "src") => image(value),
                ("a", "href") => Url::parse(value.trim())
                    .ok()
                    .filter(is_openable)
                    .map(Resource::Link),
                (_, "style") => return Some(clean_css(value).into()),
                // 其他带地址的属性都不需要。
                (_, "href" | "src" | "cite" | "background" | "longdesc") => None,
                _ => return Some(Cow::Borrowed(value)),
            }?;
            let mut resources = collected.lock().unwrap_or_else(PoisonError::into_inner);
            resources.push(resource);
            Some(format!("{PLACEHOLDER}{}", resources.len() - 1).into())
        });
    if for_display {
        builder
            .rm_clean_content_tags(["style"])
            .add_tags(["style"])
            .add_tag_attributes("style", ["type"]);
    }
    let mut html = builder.clean(html).to_string();
    if for_display {
        html = clean_style_elements(&html);
    }
    drop(builder);
    let resources = std::mem::take(&mut *resources.lock().unwrap_or_else(PoisonError::into_inner));
    Sanitized { html, resources }
}

fn image(value: &str) -> Option<Resource> {
    let value = value.trim();
    let scheme = value.split(':').next()?.to_ascii_lowercase();
    match scheme.as_str() {
        "cid" => Some(Resource::Embedded(
            percent_decode(value.get(4..)?)
                .trim_matches(['<', '>'])
                .to_owned(),
        )),
        "data" => value
            .get(..11)?
            .eq_ignore_ascii_case("data:image/")
            .then(|| Resource::Data(value.to_owned())),
        "http" | "https" => Url::parse(value).ok().map(Resource::Remote),
        _ => None,
    }
}

fn percent_decode(text: &str) -> String {
    // 借用表单解码前先保护加号，它在 Content-ID 中是普通字符。
    let text = text.replace('+', "%2B");
    url::form_urlencoded::parse(text.as_bytes())
        .next()
        .map(|(key, value)| {
            if value.is_empty() {
                key.into_owned()
            } else {
                format!("{key}={value}")
            }
        })
        .unwrap_or_default()
}

/// 去掉会加载外部内容的声明。响应头的 CSP 也会拦截，这里是第二道防线。
fn clean_css(css: &str) -> String {
    let unescaped = strip_css_noise(css);
    if !is_suspicious(&unescaped) {
        return css.to_owned();
    }
    // 逐条过滤，避免因为一个背景图丢掉整段样式。
    unescaped
        .split_inclusive([';', '{', '}'])
        .map(|piece| {
            if is_suspicious(piece) {
                // 保留结构符号，否则后面的规则会错位。
                piece.chars().filter(|c| matches!(c, '{' | '}')).collect()
            } else {
                piece.to_owned()
            }
        })
        .collect()
}

fn is_suspicious(css: &str) -> bool {
    let css = css.to_ascii_lowercase();
    [
        "url(",
        "@import",
        "expression(",
        "image-set(",
        "-moz-binding",
        "src(",
    ]
    .iter()
    .any(|needle| css.contains(needle))
}

/// 去掉注释和反斜杠转义，它们可以用来隐藏关键字。
fn strip_css_noise(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = match rest[start + 2..].find("*/") {
            Some(end) => &rest[start + 2 + end + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    if !out.contains('\\') {
        return out;
    }
    let mut decoded = String::with_capacity(out.len());
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            decoded.push(c);
            continue;
        }
        let mut code = String::new();
        while code.len() < 6 && chars.peek().is_some_and(char::is_ascii_hexdigit) {
            code.extend(chars.next());
        }
        if code.is_empty() {
            continue;
        }
        if chars.peek().is_some_and(char::is_ascii_whitespace) {
            chars.next();
        }
        if let Some(c) = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32)
            && !matches!(c, '<' | '>' | '{' | '}')
        {
            decoded.push(c);
        }
    }
    decoded
}

fn clean_style_elements(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<style") {
        let Some(open) = rest[start..].find('>').map(|i| start + i + 1) else {
            break;
        };
        let Some(close) = rest[open..].find("</style").map(|i| open + i) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&clean_css(&rest[open..close]).replace('<', ""));
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_content_is_removed() {
        let samples = [
            "<script>alert(1)</script>",
            "<img src=x onerror=alert(1)>",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<a href=\" jAvAsCrIpT:alert(1)\">x</a>",
            "<iframe src=\"https://evil.example\"></iframe>",
            "<form action=\"https://evil.example\"><input name=p></form>",
            "<svg onload=alert(1)><script>1</script></svg>",
            "<math><mtext><style><img src=x onerror=alert(1)></style></mtext></math>",
            "<style></style><script>alert(1)</script>",
            "<style><!--</style><img src=x onerror=alert(1)>--></style>",
            "<meta http-equiv=refresh content=\"0;url=https://evil.example\">",
            "<base href=\"https://evil.example\">",
            "<link rel=stylesheet href=\"https://evil.example/a.css\">",
            "<object data=\"https://evil.example\"></object>",
            "<a href=\"file:///etc/passwd\">x</a>",
            "<video src=\"https://evil.example\" autoplay></video>",
            "<img srcset=\"https://evil.example 2x\">",
            "<table background=\"https://evil.example/a.png\"><tr><td>x</td></tr></table>",
        ];
        for sample in samples {
            let html = sanitize(sample).html.to_lowercase();
            for bad in [
                "<script",
                "onerror",
                "onload",
                "javascript",
                "evil.example",
                "<iframe",
                "<form",
                "<svg",
                "<math",
                "<meta",
                "<base",
                "<link",
                "file:",
                "srcset",
            ] {
                assert!(!html.contains(bad), "{sample} -> {html}");
            }
        }
    }

    #[test]
    fn css_cannot_load_anything() {
        for css in [
            "background:url(https://evil.example/a)",
            "background:u\\72l(https://evil.example/a)",
            "background:u/**/rl(https://evil.example/a)",
            "@import 'https://evil.example/a';",
            "background:image-set('https://evil.example/a' 1x)",
        ] {
            for html in [
                format!("<p style=\"{css};color:red\">x</p>"),
                format!("<style>p{{{css};color:red}} b{{color:blue}}</style><p>x</p>"),
            ] {
                let out = sanitize(&html).html;
                assert!(!out.contains("evil.example"), "{html} -> {out}");
            }
        }
        let out = sanitize("<style>p{background:url(x);color:red}</style>").html;
        assert!(out.contains("color:red"), "{out}");
    }

    #[test]
    fn resources_become_numbers() {
        let html = "<img src=\"cid:a%40b\"><img src=\"https://t.example/p.gif?u=1&amp;v=2\">\
                    <a href=\"https://example.com/?a=1&amp;b=2\">go</a>\
                    <img src=\"data:image/png;base64,AAAA\"><img src=\"data:text/html,x\">";
        let sanitized = sanitize(html);
        assert_eq!(
            sanitized.resources,
            [
                Resource::Embedded("a@b".into()),
                Resource::Remote("https://t.example/p.gif?u=1&v=2".parse().unwrap()),
                Resource::Link("https://example.com/?a=1&b=2".parse().unwrap()),
                Resource::Data("data:image/png;base64,AAAA".into()),
            ]
        );
        assert!(sanitized.has_remote_images());
        assert!(!sanitized.html.contains("example"));
        let out = sanitized.resolve(|index, resource| {
            matches!(resource, Resource::Link(_)).then(|| format!("x://{index}?a&b"))
        });
        assert!(out.contains("href=\"x://2?a&amp;b\""), "{out}");
        assert!(!out.contains(PLACEHOLDER));
    }

    #[test]
    fn placeholder_text_in_mail_is_left_alone() {
        let sanitized = sanitize(
            "<p title=\"ma-resource:0\">ma-resource:0</p><a href=\"https://a.example\">x</a>",
        );
        let out = sanitized.resolve(|_, _| Some("REPLACED".into()));
        assert!(out.contains(">ma-resource:0<"), "{out}");
        let text = from_text("\"ma-resource:0\" https://a.example");
        let out = text.resolve(|_, _| Some("REPLACED".into()));
        assert_eq!(out.matches("REPLACED").count(), 1, "{out}");
    }

    #[test]
    fn plain_text_is_escaped_and_linked() {
        let out = from_text("<b> https://example.com/a?b=1。 me@example.com javascript:alert(1)");
        assert!(out.html.contains("&lt;b&gt;"));
        assert_eq!(
            out.resources,
            [
                Resource::Link("https://example.com/a?b=1".parse().unwrap()),
                Resource::Link("mailto:me@example.com".parse().unwrap()),
            ]
        );
    }

    #[test]
    fn quotes_keep_links_but_not_stylesheets() {
        let out = sanitize_quote(
            "<style>p{color:red}</style><p style=\"color:red\">x</p>\
             <img src=\"cid:a\"><a href=\"https://example.com/\">y</a>",
        );
        assert!(!out.contains("<style"));
        assert!(out.contains("style=\"color:red\""));
        assert!(out.contains("src=\"cid:a\""));
        assert!(out.contains("href=\"https://example.com/\""));
    }
}
