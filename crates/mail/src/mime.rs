//! 邮件头与正文片段的解码。

use encoding_rs::GB18030;
use mail_parser::{MessageParser, decoders::html::html_to_text};
use serde::{Deserialize, Serialize};

use crate::structure::Part;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub address: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Headers {
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub from: Option<Contact>,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub reply_to: Vec<Contact>,
    pub subject: String,
    /// 邮件自称的时间，UTC 毫秒。
    pub date: Option<i64>,
}

impl Headers {
    pub fn parse(raw: &[u8]) -> Self {
        let raw = to_utf8(raw);
        let Some(message) = MessageParser::default().parse_headers(&*raw) else {
            return Self::default();
        };
        let contacts = |list: Option<mail_parser::AddressList<'_>>| -> Vec<Contact> {
            list.into_iter()
                .flat_map(|list| list.mailboxes())
                .filter_map(|mailbox| {
                    let address = mailbox.address()?.trim().to_owned();
                    let name = mailbox.name().map(clean).filter(|name| !name.is_empty());
                    Some(Contact { name, address })
                })
                .collect()
        };
        let ids = |list: Option<mail_parser::TextList<'_>>| -> Vec<String> {
            list.into_iter()
                .flat_map(|list| list.iter().map(str::to_owned).collect::<Vec<_>>())
                .collect()
        };
        Self {
            message_id: message.message_id().map(str::to_owned),
            in_reply_to: ids(message.in_reply_to()),
            references: ids(message.references()),
            from: contacts(message.from()).into_iter().next(),
            to: contacts(message.to()),
            cc: contacts(message.cc()),
            reply_to: contacts(message.reply_to()),
            subject: message.subject().map(clean).unwrap_or_default(),
            date: message.date().map(|date| date.to_timestamp() * 1000),
        }
    }
}

/// 解码一个文本片段。
pub fn decode_text(part: &Part, body: &[u8]) -> String {
    let charset = part.charset.as_deref().unwrap_or_default();
    let declared = !charset.is_empty() && !charset.eq_ignore_ascii_case("us-ascii");
    // 没有声明编码时，中文邮件大多是 GBK，其余按 UTF-8 处理。
    let charset = if declared {
        charset.to_owned()
    } else if std::str::from_utf8(&decode_bytes(part, body)).is_ok() {
        "utf-8".to_owned()
    } else {
        "gb18030".to_owned()
    };
    let raw = wrap("text/plain", Some(&charset), &part.encoding, body);
    MessageParser::default()
        .parse(&raw)
        .and_then(|message| message.root().root_part().text().map(|t| t.into_owned()))
        .unwrap_or_default()
}

/// 还原传输编码，得到原始内容。
pub fn decode_bytes(part: &Part, body: &[u8]) -> Vec<u8> {
    let raw = wrap("application/octet-stream", None, &part.encoding, body);
    MessageParser::default()
        .parse(&raw)
        .map(|message| message.root().root_part().decoded().into_owned())
        .unwrap_or_default()
}

fn wrap(content_type: &str, charset: Option<&str>, encoding: &str, body: &[u8]) -> Vec<u8> {
    let token = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric() || "-_.:+".contains(*c))
            .collect()
    };
    let mut raw = format!("Content-Type: {content_type}");
    if let Some(charset) = charset {
        raw.push_str(&format!("; charset=\"{}\"", token(charset)));
    }
    raw.push_str(&format!(
        "\r\nContent-Transfer-Encoding: {}\r\n\r\n",
        token(encoding)
    ));
    let mut raw = raw.into_bytes();
    raw.extend_from_slice(body);
    raw
}

/// 列表中显示的摘要。`html` 表示传入的是 HTML。
pub fn preview(text: &str, html: bool) -> String {
    const MAX_CHARS: usize = 160;
    let converted;
    let text = if html {
        converted = html_to_text(text);
        &converted
    } else {
        text
    };
    let mut out = String::new();
    let mut length = 0;
    for word in text.split_whitespace() {
        if length > 0 {
            out.push(' ');
            length += 1;
        }
        for c in word.chars() {
            // 只取了正文开头，截断处可能出现替换字符。零宽字符常用来填充摘要。
            if matches!(
                c,
                '\u{FFFD}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{34F}' | '\u{AD}'
            ) {
                continue;
            }
            out.push(c);
            length += 1;
            if length >= MAX_CHARS {
                return out;
            }
        }
    }
    out.trim_end().to_owned()
}

pub fn html_text(html: &str) -> String {
    html_to_text(html)
}

/// 从整封原文中解析出的内容，用于服务器给不出结构的邮件。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RawMessage {
    pub text: Option<String>,
    pub html: Option<String>,
    /// `path` 为附件序号，用于 [`raw_attachment`]；`size` 是解码后的大小。
    pub attachments: Vec<Part>,
}

pub fn parse_message(raw: &[u8]) -> RawMessage {
    let Some(message) = MessageParser::default().parse(raw) else {
        return RawMessage::default();
    };
    let kind = |part: &mail_parser::MessagePart<'_>| {
        part.content_type()
            .map_or_else(String::new, |t| {
                format!("{}/{}", t.ctype(), t.subtype().unwrap_or_default())
            })
            .to_ascii_lowercase()
    };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join("\n"));
    let text = message
        .text_body()
        .filter(|part| kind(part) != "text/html")
        .filter_map(|part| part.text().map(|text| text.into_owned()))
        .collect();
    let html = message
        .html_body()
        .filter(|part| kind(part) == "text/html")
        .filter_map(|part| part.text().map(|text| text.into_owned()))
        .collect();
    let attachments = message
        .attachments()
        .enumerate()
        .map(|(index, part)| {
            let content_type = Some(kind(&part))
                .filter(|kind| kind.len() > 1)
                .unwrap_or_else(|| "application/octet-stream".into());
            Part {
                path: index.to_string(),
                content_type,
                size: u32::try_from(part.decoded_len()).unwrap_or(u32::MAX),
                file_name: part.attachment_name().map(clean),
                content_id: part
                    .content_id()
                    .map(|id| id.trim_matches(['<', '>']).to_owned()),
                attachment: part.is_attachment(),
                ..Default::default()
            }
        })
        .collect();
    RawMessage {
        text: join(text),
        html: join(html),
        attachments,
    }
}

/// 取出 [`parse_message`] 列出的附件。
pub fn raw_attachment(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    let message = MessageParser::default().parse(raw)?;
    let part = message.attachments().nth(index)?;
    Some(part.decoded().into_owned())
}

/// 邮件头本应是 ASCII 或 UTF-8，老旧客户端会直接写 GBK。
fn to_utf8(raw: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if std::str::from_utf8(raw).is_ok() {
        return raw.into();
    }
    GB18030.decode(raw).0.into_owned().into_bytes().into()
}

/// 去掉换行等控制字符，防止显示或后续引用时注入内容。
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_message_is_parsed_without_server_structure() {
        let mail = crate::compose::Outgoing {
            text: "纯文本".into(),
            html: Some("<b>网页</b>".into()),
            attachments: vec![crate::compose::Attachment {
                file_name: "说明.txt".into(),
                content_type: "text/plain".into(),
                data: "附件内容".into(),
                content_id: None,
            }],
            ..Default::default()
        };
        let raw = mail.compose().wire;
        let parsed = parse_message(&raw);
        assert_eq!(parsed.text.as_deref().map(str::trim), Some("纯文本"));
        assert_eq!(parsed.html.as_deref().map(str::trim), Some("<b>网页</b>"));
        let [file] = &parsed.attachments[..] else {
            panic!("{parsed:?}")
        };
        assert_eq!(file.file_name.as_deref(), Some("说明.txt"));
        assert_eq!(file.content_type, "text/plain");
        assert_eq!(raw_attachment(&raw, 0).unwrap(), "附件内容".as_bytes());
        assert!(raw_attachment(&raw, 1).is_none());
        assert_eq!(parse_message(b""), RawMessage::default());
    }

    fn part(charset: Option<&str>, encoding: &str) -> Part {
        Part {
            content_type: "text/plain".into(),
            charset: charset.map(Into::into),
            encoding: encoding.into(),
            ..Default::default()
        }
    }

    #[test]
    fn decodes_east_asian_bodies() {
        let gbk = GB18030.encode("你好，世界").0;
        assert_eq!(
            decode_text(&part(Some("gb2312"), "8bit"), &gbk),
            "你好，世界"
        );
        assert_eq!(decode_text(&part(Some("GBK"), "8bit"), &gbk), "你好，世界");
        // 没有声明编码，或错误声明为 us-ascii。
        assert_eq!(decode_text(&part(None, "8bit"), &gbk), "你好，世界");
        assert_eq!(
            decode_text(&part(Some("US-ASCII"), "8bit"), &gbk),
            "你好，世界"
        );
        assert_eq!(
            decode_text(&part(Some("utf-8"), "base64"), b"5L2g5aW9"),
            "你好"
        );
        assert_eq!(
            decode_text(
                &part(Some("utf-8"), "QUOTED-PRINTABLE"),
                b"=E4=BD=A0=\r\n=E5=A5=BD"
            ),
            "你好"
        );
        // GB18030 四字节字符。
        let four = GB18030.encode("𠀀").0;
        assert_eq!(decode_text(&part(Some("gb18030"), "8bit"), &four), "𠀀");
        let jis = encoding_rs::ISO_2022_JP.encode("日本語").0;
        assert_eq!(
            decode_text(&part(Some("iso-2022-jp"), "7bit"), &jis),
            "日本語"
        );
    }

    #[test]
    fn decodes_headers() {
        let raw = b"From: =?GB2312?B?1cXI/Q==?= <zhang@example.com>\r\n\
            To: \"Doe, Jane\" <jane@example.com>, bob@example.com\r\n\
            Subject: =?ISO-2022-JP?B?GyRCRnxLXDhsGyhC?=\r\n\
            Date: Tue, 1 Dec 2026 10:00:00 +0800\r\n\
            Message-ID: <a@x>\r\nReferences: <b@x>\r\n <c@x>\r\n\r\n";
        let headers = Headers::parse(raw);
        let from = headers.from.unwrap();
        assert_eq!(from.name.as_deref(), Some("张三"));
        assert_eq!(from.address, "zhang@example.com");
        assert_eq!(headers.to.len(), 2);
        assert_eq!(headers.to[0].name.as_deref(), Some("Doe, Jane"));
        assert_eq!(headers.subject, "日本語");
        assert_eq!(headers.date, Some(1_796_090_400_000));
        assert_eq!(headers.message_id.as_deref(), Some("a@x"));
        assert_eq!(headers.references, ["b@x", "c@x"]);
    }

    #[test]
    fn decodes_raw_gbk_headers() {
        let mut raw = b"Subject: ".to_vec();
        raw.extend_from_slice(&GB18030.encode("会议通知").0);
        raw.extend_from_slice(b"\r\nFrom: a@example.com\r\n\r\n");
        assert_eq!(Headers::parse(&raw).subject, "会议通知");
    }

    #[test]
    fn preview_collapses_whitespace_and_padding() {
        assert_eq!(preview("a\r\n\r\n  b\u{200B}\u{FFFD}", false), "a b");
        let html = "<style>p{color:red}</style><p>Hi&nbsp;there</p><p>x</p>";
        assert_eq!(preview(html, true), "Hi there x");
        assert_eq!(preview(&"长".repeat(500), false).chars().count(), 160);
    }
}
