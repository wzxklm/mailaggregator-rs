//! Mozilla autoconfig 格式的解析。

use roxmltree::{Document, Node, ParsingOptions};

use crate::{Endpoint, Security};

pub(super) struct Autoconfig {
    pub imap: Endpoint,
    pub imap_user: String,
    pub smtp: Option<Endpoint>,
}

/// 解析配置。只采用加密的服务器；没有可用 IMAP 服务器时返回 `None`。
pub(super) fn parse(xml: &str, local: &str, domain: &str) -> Option<Autoconfig> {
    // 默认拒绝 DTD，因此不受实体展开攻击影响。
    let document = Document::parse_with_options(xml, ParsingOptions::default()).ok()?;
    let provider = child(document.root_element(), "emailProvider")?;
    let fill = |text: &str| {
        text.replace("%EMAILADDRESS%", &format!("{local}@{domain}"))
            .replace("%EMAILLOCALPART%", local)
            .replace("%EMAILDOMAIN%", domain)
    };
    let servers = |tag: &'static str, kind: &'static str| {
        provider
            .children()
            .filter(move |n| n.has_tag_name(tag))
            .filter(move |n| {
                n.attribute("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case(kind))
            })
            .filter_map(|node| Some((endpoint(node, fill)?, node)))
            // 稳定排序：同为加密方式时保持服务商给出的顺序。
            .min_by_key(|(endpoint, _)| endpoint.security != Security::Tls)
    };

    let (imap, node) = servers("incomingServer", "imap")?;
    let imap_user = text(node, "username")
        .map(&fill)
        .filter(|user| !user.is_empty() && !user.contains('%'))
        .unwrap_or_else(|| format!("{local}@{domain}"));
    Some(Autoconfig {
        imap,
        imap_user,
        smtp: servers("outgoingServer", "smtp").map(|(endpoint, _)| endpoint),
    })
}

fn endpoint(node: Node<'_, '_>, fill: impl Fn(&str) -> String) -> Option<Endpoint> {
    let security = match text(node, "socketType")?.to_ascii_uppercase().as_str() {
        "SSL" => Security::Tls,
        "STARTTLS" => Security::StartTls,
        _ => return None,
    };
    let host = fill(text(node, "hostname")?).to_ascii_lowercase();
    url::Host::parse(&host).ok()?;
    Some(Endpoint {
        host,
        port: text(node, "port")?.parse().ok().filter(|port| *port != 0)?,
        security,
    })
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name(name))
}

fn text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(node, name)?.text().map(str::trim)
}
