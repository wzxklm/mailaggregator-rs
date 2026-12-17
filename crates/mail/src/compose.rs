//! 构造待发送的邮件。

use mail_builder::{
    MessageBuilder,
    headers::{address::Address, message_id::MessageId},
    mime::{BodyPart, MimePart},
};
use rand::{Rng, distr::Alphanumeric};
use thiserror::Error;

use crate::Contact;

#[derive(Debug, Error, Eq, PartialEq)]
pub enum AddressError {
    #[error("邮箱地址无效：{0}")]
    Invalid(String),
}

#[derive(Clone, Debug, Default)]
pub struct Attachment {
    pub file_name: String,
    pub content_type: String,
    pub data: Vec<u8>,
    /// 正文中以 `cid:` 引用的图片。
    pub content_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Outgoing {
    pub from: Contact,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub bcc: Vec<Contact>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

pub struct Composed {
    pub message_id: String,
    /// 交给服务器发送的内容，不含密送收件人。
    pub wire: Vec<u8>,
    /// 存入“已发送”的副本，保留密送收件人供自己查看。
    pub sent_copy: Vec<u8>,
    /// 全部收件人，含密送，已去重。
    pub recipients: Vec<String>,
}

impl Outgoing {
    pub fn compose(&self) -> Composed {
        let domain = self
            .from
            .address
            .rsplit_once('@')
            .map_or("localhost", |(_, domain)| domain);
        let random: String = rand::rng()
            .sample_iter(Alphanumeric)
            .take(32)
            .map(char::from)
            .collect();
        let message_id = format!("{random}@{}", single_token(domain));

        let mut builder = MessageBuilder::new()
            .message_id(MessageId::new(message_id.clone()))
            .from(address(&self.from))
            .subject(single_line(&self.subject))
            .body(self.body());
        if !self.to.is_empty() {
            builder = builder.to(addresses(&self.to));
        }
        if !self.cc.is_empty() {
            builder = builder.cc(addresses(&self.cc));
        }
        if let Some(id) = &self.in_reply_to {
            builder = builder.in_reply_to(MessageId::new(single_token(id)));
        }
        if !self.references.is_empty() {
            let ids: Vec<String> = self.references.iter().map(|id| single_token(id)).collect();
            builder = builder.references(MessageId::new_list(ids.into_iter()));
        }
        let mut wire = Vec::new();
        builder.serialize(&mut wire);

        let mut recipients: Vec<String> = Vec::new();
        for contact in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            if !recipients
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&contact.address))
            {
                recipients.push(contact.address.clone());
            }
        }

        let mut sent_copy = Vec::with_capacity(wire.len() + 256);
        if !self.bcc.is_empty() {
            let list: Vec<String> = self
                .bcc
                .iter()
                .map(|contact| format!("<{}>", single_token(&contact.address)))
                .collect();
            sent_copy.extend_from_slice(format!("Bcc: {}\r\n", list.join(",\r\n ")).as_bytes());
        }
        sent_copy.extend_from_slice(&wire);
        Composed {
            message_id,
            wire,
            sent_copy,
            recipients,
        }
    }

    fn body(&self) -> MimePart<'_> {
        let text = MimePart::new("text/plain", BodyPart::Text(self.text.as_str().into()));
        let (inline, attached): (Vec<_>, Vec<_>) = self
            .attachments
            .iter()
            .partition(|attachment| attachment.content_id.is_some() && self.html.is_some());

        let mut body = match &self.html {
            None => text,
            Some(html) => {
                let mut html = MimePart::new("text/html", BodyPart::Text(html.as_str().into()));
                if !inline.is_empty() {
                    let mut parts = vec![html];
                    parts.extend(inline.into_iter().map(attachment_part));
                    html = MimePart::new("multipart/related", parts);
                }
                MimePart::new("multipart/alternative", vec![text, html])
            }
        };
        if !attached.is_empty() {
            let mut parts = vec![body];
            parts.extend(attached.into_iter().map(attachment_part));
            body = MimePart::new("multipart/mixed", parts);
        }
        body
    }
}

fn attachment_part(attachment: &Attachment) -> MimePart<'_> {
    // message/* 不允许使用 base64，改按普通文件发送。
    let valid = attachment
        .content_type
        .split_once('/')
        .is_some_and(|(kind, subtype)| {
            let token = |text: &str| {
                !text.is_empty()
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
            };
            token(kind) && token(subtype) && !matches!(kind, "message" | "multipart")
        });
    let content_type = if valid {
        attachment.content_type.as_str()
    } else {
        "application/octet-stream"
    };
    let part = MimePart::new(
        content_type,
        BodyPart::Binary(attachment.data.as_slice().into()),
    );
    match &attachment.content_id {
        Some(id) => part.inline().cid(single_token(id)),
        None => part.attachment(single_line(&attachment.file_name)),
    }
}

fn address(contact: &Contact) -> Address<'static> {
    Address::new_address(
        contact.name.as_deref().map(single_line),
        single_token(&contact.address),
    )
}

fn addresses(contacts: &[Contact]) -> Address<'static> {
    Address::new_list(contacts.iter().map(address).collect())
}

fn single_line(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    text.trim().to_owned()
}

/// 去掉空白、控制字符和尖括号，防止注入额外的邮件头。
fn single_token(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '<' | '>'))
        .collect()
}

/// 解析用户输入的收件人，支持 `名称 <地址>` 和中英文分隔符。
pub fn parse_recipients(input: &str) -> Result<Vec<Contact>, AddressError> {
    let mut items = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut bracketed) = (false, false);
    for c in input.chars() {
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => bracketed = true,
            '>' if !quoted => bracketed = false,
            _ => {}
        }
        if matches!(c, ',' | ';' | '，' | '；' | '、' | '\n' | '\r') && !quoted && !bracketed {
            items.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    items.push(current);
    items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(parse_contact)
        .collect()
}

fn parse_contact(item: &str) -> Result<Contact, AddressError> {
    let invalid = || AddressError::Invalid(item.to_owned());
    let (name, address) = match item.rsplit_once('<') {
        Some((name, rest)) => {
            let address = rest.strip_suffix('>').ok_or_else(invalid)?;
            let name = name.trim().trim_matches('"').replace("\\\"", "\"");
            (Some(name).filter(|name| !name.is_empty()), address.trim())
        }
        None => (None, item),
    };
    let (local, domain) = address.rsplit_once('@').ok_or_else(invalid)?;
    let bad = |c: char| c.is_control() || c.is_whitespace() || "<>,;\"()[]:\\@".contains(c);
    if local.is_empty() || local.contains(bad) || domain.is_empty() || domain.contains(bad) {
        return Err(invalid());
    }
    let domain = if domain.is_ascii() {
        domain.to_owned()
    } else {
        // 国际化域名转换为 ASCII 形式。
        url::Host::parse(domain).map_err(|_| invalid())?.to_string()
    };
    Ok(Contact {
        name,
        address: format!("{local}@{domain}"),
    })
}

#[cfg(test)]
mod tests {
    use mail_parser::MessageParser;

    use super::*;

    fn contact(address: &str) -> Contact {
        Contact {
            name: None,
            address: address.into(),
        }
    }

    fn sample() -> Outgoing {
        Outgoing {
            from: Contact {
                name: Some("张三".into()),
                address: "me@example.com".into(),
            },
            to: vec![contact("a@example.com")],
            cc: vec![contact("A@example.com"), contact("b@example.com")],
            bcc: vec![contact("hidden@example.com")],
            subject: "你好\r\nX-Evil: 1".into(),
            text: "正文\n.\n结束".into(),
            ..Default::default()
        }
    }

    #[test]
    fn bcc_never_reaches_the_wire() {
        let composed = sample().compose();
        let wire = String::from_utf8(composed.wire).unwrap();
        assert!(!wire.to_lowercase().contains("bcc"));
        assert!(!wire.contains("hidden"));
        assert_eq!(
            composed.recipients,
            ["a@example.com", "b@example.com", "hidden@example.com"]
        );
        let copy = String::from_utf8(composed.sent_copy).unwrap();
        assert!(copy.starts_with("Bcc: <hidden@example.com>\r\n"));
    }

    #[test]
    fn headers_cannot_be_injected() {
        let mut mail = sample();
        mail.in_reply_to = Some("x@y>\r\nX-Evil: 2".into());
        mail.references = vec!["r@y\r\nX-Evil: 3".into()];
        mail.attachments.push(Attachment {
            file_name: "a\r\nX-Evil: 4".into(),
            content_type: "text/plain\r\nX-Evil: 5".into(),
            ..Default::default()
        });
        let composed = mail.compose();
        let message = MessageParser::default().parse(&composed.wire).unwrap();
        for part in message.parts() {
            assert!(
                part.headers()
                    .iter()
                    .all(|header| !header.name().as_str().eq_ignore_ascii_case("x-evil"))
            );
        }
        assert!(message.subject().unwrap().contains("X-Evil"));
    }

    #[test]
    fn structure_matches_content() {
        let mut mail = sample();
        mail.html = Some("<p>hi</p><img src=\"cid:logo@x\">".into());
        mail.attachments = vec![
            Attachment {
                content_type: "image/png".into(),
                data: vec![1, 2, 3],
                content_id: Some("logo@x".into()),
                ..Default::default()
            },
            Attachment {
                file_name: "报告 2026.pdf".into(),
                content_type: "application/pdf".into(),
                data: vec![0, 255, 10, 13],
                ..Default::default()
            },
        ];
        let composed = mail.compose();
        let message = MessageParser::default().parse(&composed.wire).unwrap();
        assert!(message.is_content_type("multipart", "mixed"));
        assert_eq!(
            message.body_text(0).unwrap().trim_end(),
            "正文\r\n.\r\n结束".replace("\r\n", "\n")
        );
        assert!(message.body_html(0).unwrap().contains("cid:logo@x"));
        let names: Vec<_> = message
            .attachments()
            .filter_map(|part| part.attachment_name().map(str::to_owned))
            .collect();
        assert_eq!(names, ["报告 2026.pdf"]);
        let pdf = message
            .parts()
            .find(|p| p.is_content_type("application", "pdf"));
        assert_eq!(&*pdf.unwrap().decoded(), [0, 255, 10, 13]);
    }

    #[test]
    fn recipients_are_parsed_and_validated() {
        let list = parse_recipients("\"Doe, Jane\" <jane@example.com>；bob@例子.com，\n c@d.com ;")
            .unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name.as_deref(), Some("Doe, Jane"));
        assert_eq!(list[1].address, "bob@xn--fsqu00a.com");
        for bad in [
            "nobody",
            "@x.com",
            "a@",
            "a b@x.com",
            "a@x.com>",
            "A <a@x.com",
            "a@b@c.com",
        ] {
            assert!(parse_recipients(bad).is_err(), "{bad}");
        }
        assert!(parse_recipients(" , ;").unwrap().is_empty());
    }
}
