//! 写信：准备回复和转发、生成引用、发送并保存副本。
//!
//! 引用内容不放进用户的编辑框，只在发送时生成一次；
//! 收件人和主题完全以用户最后看到的为准。

use chrono::{Local, TimeZone};
use ma_mail::{
    Contact,
    compose::{Attachment, Outgoing, parse_recipients},
    html::{Resource, escape, sanitize, sanitize_quote},
    mime, quirks,
};
use ma_store::{AttachmentInfo, MessageDetail};
use serde::{Deserialize, Serialize};

use crate::{Engine, EngineError};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplyKind {
    Reply,
    ReplyAll,
    Forward,
}

/// 引用说明文字使用的语言。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Zh,
}

/// 打开写信窗口时预先填好的内容，用户可以任意修改。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefilled {
    pub account_id: i64,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub quote: Quote,
    /// 转发时默认带上的原附件。
    pub attachments: Vec<AttachmentInfo>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub message_id: i64,
    pub kind: ReplyKind,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub account_id: i64,
    pub to: String,
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub bcc: String,
    pub subject: String,
    pub text: String,
    /// 为空时不引用原邮件。
    #[serde(default)]
    pub quote: Option<Quote>,
    #[serde(default)]
    pub language: Language,
    /// 原邮件中需要一并发送的附件。
    #[serde(default)]
    pub forwarded: Vec<i64>,
}

/// 用户添加的文件。
#[derive(Clone, Debug)]
pub struct File {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SentCopy {
    /// 已存入“已发送”，或服务商会自动保存。
    Saved,
    /// 邮件已发出，但没能保存副本。
    Missing,
}

impl Engine {
    pub async fn prepare_reply(&self, id: i64, kind: ReplyKind) -> Result<Prefilled, EngineError> {
        // 提前取得正文，发送时就不必再等待。
        let detail = self.load_message(id).await?;
        let account = self.account(detail.info.account_id).await?;
        Ok(prefill(&detail, &account.email, kind))
    }

    /// 发送邮件。返回成功时邮件已被服务器接收。
    pub async fn send(&self, draft: Draft, files: Vec<File>) -> Result<SentCopy, EngineError> {
        let account = self.account(draft.account_id).await?;
        let mut mail = Outgoing {
            from: Contact {
                name: account.settings.display_name.clone(),
                address: account.email.clone(),
            },
            to: parse_recipients(&draft.to)?,
            cc: parse_recipients(&draft.cc)?,
            bcc: parse_recipients(&draft.bcc)?,
            subject: draft.subject.clone(),
            text: draft.text.clone(),
            ..Default::default()
        };
        if mail.to.is_empty() && mail.cc.is_empty() && mail.bcc.is_empty() {
            return Err(EngineError::NoRecipients);
        }
        if let Some(quote) = draft.quote {
            let original = self.load_message(quote.message_id).await?;
            let images = append_quote(&mut mail, &original, quote.kind, draft.language);
            for image in images {
                let data = self.download(image.id).await?;
                mail.attachments.push(Attachment {
                    file_name: image.file_name,
                    content_type: image.content_type,
                    content_id: image.content_id,
                    data,
                });
            }
        }
        for id in draft.forwarded {
            let info = self.attachment(id).await?;
            let data = self.download(id).await?;
            mail.attachments.push(Attachment {
                file_name: info.file_name,
                content_type: info.content_type,
                content_id: None,
                data,
            });
        }
        mail.attachments
            .extend(files.into_iter().map(|file| Attachment {
                file_name: file.name,
                content_type: file.content_type,
                content_id: None,
                data: file.data,
            }));

        let composed = mail.compose();
        let mut smtp = self.connector(account.id).await?.smtp().await?;
        smtp.send(&account.email, &composed.recipients, &composed.wire)
            .await?;
        smtp.quit().await;

        if quirks::saves_sent_mail(&account.settings.smtp.host) {
            return Ok(SentCopy::Saved);
        }
        // 邮件已经发出，保存副本失败不能报告为发送失败，否则用户会重发。
        let (message_id, copy) = (composed.message_id, composed.sent_copy);
        let saved = self
            .jobs(account.id)?
            .run(move |worker| Box::pin(worker.save_sent(message_id, copy)))
            .await;
        Ok(match saved {
            Ok(true) => SentCopy::Saved,
            Ok(false) => SentCopy::Missing,
            Err(err) => {
                tracing::warn!(account = account.id, error = %err.log_text(), "未能保存已发送邮件");
                SentCopy::Missing
            }
        })
    }
}

fn prefill(original: &MessageDetail, own: &str, kind: ReplyKind) -> Prefilled {
    let info = &original.info;
    let is_own = |contact: &&Contact| contact.address.eq_ignore_ascii_case(own);
    let (mut to, mut cc) = (Vec::new(), Vec::new());
    if kind != ReplyKind::Forward {
        to = if is_own(&&info.from) {
            // 对自己发出的邮件点回复，是想继续写给原来的收件人。
            info.to.clone()
        } else if original.reply_to.is_empty() {
            vec![info.from.clone()]
        } else {
            original.reply_to.clone()
        };
    }
    if kind == ReplyKind::ReplyAll {
        let others = info.to.iter().chain(&original.cc);
        for contact in others.filter(|contact| !is_own(contact)) {
            let known = |list: &[Contact]| {
                list.iter()
                    .any(|c| c.address.eq_ignore_ascii_case(&contact.address))
            };
            if !known(&to) && !known(&cc) {
                cc.push(contact.clone());
            }
        }
    }
    Prefilled {
        account_id: info.account_id,
        to: format_contacts(&to),
        cc: format_contacts(&cc),
        subject: reply_subject(&info.subject, kind),
        quote: Quote {
            message_id: info.id,
            kind,
        },
        attachments: match kind {
            ReplyKind::Forward => original
                .attachments
                .iter()
                .filter(|attachment| !attachment.inline)
                .cloned()
                .collect(),
            _ => Vec::new(),
        },
    }
}

/// 已有相同含义的前缀时不再重复添加，包括常见的中文写法。
fn reply_subject(subject: &str, kind: ReplyKind) -> String {
    let (prefix, known): (&str, &[&str]) = match kind {
        ReplyKind::Forward => ("Fwd: ", &["fwd:", "fw:", "转发:", "转发："]),
        _ => ("Re: ", &["re:", "回复:", "回复：", "答复:", "答复："]),
    };
    let lower = subject.trim_start().to_lowercase();
    if known.iter().any(|known| lower.starts_with(known)) {
        subject.trim().to_owned()
    } else {
        format!("{prefix}{}", subject.trim())
    }
}

fn format_contacts(contacts: &[Contact]) -> String {
    let format = |contact: &Contact| match &contact.name {
        // 名字中有标点时必须加引号，否则逗号会被当成地址的分隔。
        Some(name) if name.contains(|c: char| c.is_ascii_punctuation()) => {
            let name = name.replace(['"', '\\'], "'");
            format!("\"{name}\" <{}>", contact.address)
        }
        Some(name) => format!("{name} <{}>", contact.address),
        None => contact.address.clone(),
    };
    contacts.iter().map(format).collect::<Vec<_>>().join(", ")
}

/// 把原邮件附在新内容之后，返回引用中用到的内嵌图片。
fn append_quote(
    mail: &mut Outgoing,
    original: &MessageDetail,
    kind: ReplyKind,
    language: Language,
) -> Vec<AttachmentInfo> {
    let body = original.body.clone().unwrap_or_default();
    let plain = match (&body.text, &body.html) {
        (Some(text), _) => text.clone(),
        (None, Some(html)) => mime::html_text(html),
        (None, None) => String::new(),
    };
    let header = quote_header(original, kind, language);
    let own_text = mail.text.trim_end().to_owned();
    let quoted_text = if kind == ReplyKind::Forward {
        plain.trim_end().to_owned()
    } else {
        plain
            .trim_end()
            .lines()
            .map(|line| match line {
                "" => ">".to_owned(),
                line if line.starts_with('>') => format!(">{line}"),
                line => format!("> {line}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    mail.text = format!("{own_text}\n\n{header}\n\n{quoted_text}\n");

    let quoted_html = match &body.html {
        Some(html) => sanitize_quote(html),
        None => to_html(&plain),
    };
    let style = match kind {
        ReplyKind::Forward => "",
        _ => " style=\"margin:0 0 0 .8ex;border-left:1px solid #ccc;padding-left:1ex\"",
    };
    let tag = match kind {
        ReplyKind::Forward => "div",
        _ => "blockquote",
    };
    mail.html = Some(format!(
        "{}<br>{}<br><{tag}{style}>{quoted_html}</{tag}>",
        to_html(&own_text),
        to_html(&header)
    ));

    if kind != ReplyKind::Forward {
        mail.in_reply_to = original.message_id.clone();
    }
    mail.references = original.references.clone();
    if let Some(id) = &original.message_id
        && !mail.references.contains(id)
    {
        mail.references.push(id.clone());
    }

    let used: Vec<String> = body
        .html
        .iter()
        .flat_map(|html| sanitize(html).resources)
        .filter_map(|resource| match resource {
            Resource::Embedded(id) => Some(id),
            _ => None,
        })
        .collect();
    original
        .attachments
        .iter()
        .filter(|a| a.inline && a.content_id.as_ref().is_some_and(|id| used.contains(id)))
        .cloned()
        .collect()
}

fn to_html(text: &str) -> String {
    format!(
        "<div>{}</div>",
        escape(text).replace("\r\n", "\n").replace('\n', "<br>")
    )
}

fn quote_header(original: &MessageDetail, kind: ReplyKind, language: Language) -> String {
    let info = &original.info;
    let date = Local
        .timestamp_millis_opt(info.date)
        .single()
        .map(|date| date.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    let person = |contact: &Contact| match &contact.name {
        Some(name) => format!("{name} <{}>", contact.address),
        None => contact.address.clone(),
    };
    let from = person(&info.from);
    if kind != ReplyKind::Forward {
        return match language {
            Language::En => format!("On {date}, {from} wrote:"),
            Language::Zh => format!("{from} 于 {date} 写道："),
        };
    }
    let to = info.to.iter().map(person).collect::<Vec<_>>().join(", ");
    let cc = original
        .cc
        .iter()
        .map(person)
        .collect::<Vec<_>>()
        .join(", ");
    let labels = match language {
        Language::En => [
            "Forwarded message",
            "From: ",
            "Date: ",
            "Subject: ",
            "To: ",
            "Cc: ",
        ],
        Language::Zh => [
            "转发的邮件",
            "发件人：",
            "日期：",
            "主题：",
            "收件人：",
            "抄送：",
        ],
    };
    let mut lines = vec![format!("---------- {} ----------", labels[0])];
    for (label, value) in labels[1..]
        .iter()
        .zip([&from, &date, &info.subject, &to, &cc])
    {
        if !value.is_empty() {
            lines.push(format!("{label}{value}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use ma_store::{Body, MessageInfo};

    use super::*;

    fn contact(address: &str) -> Contact {
        Contact {
            name: None,
            address: address.into(),
        }
    }

    fn original() -> MessageDetail {
        MessageDetail {
            info: MessageInfo {
                id: 7,
                account_id: 1,
                folder_id: 1,
                from: Contact {
                    name: Some("发件 \"人\"".into()),
                    address: "boss@x.com".into(),
                },
                to: vec![contact("Me@x.com"), contact("b@x.com")],
                subject: "计划".into(),
                date: 0,
                preview: String::new(),
                is_read: true,
                is_flagged: false,
                has_attachments: false,
            },
            cc: vec![contact("c@x.com"), contact("B@x.com")],
            reply_to: Vec::new(),
            attachments: Vec::new(),
            uid: 1,
            message_id: Some("m1@x".into()),
            references: vec!["m0@x".into()],
            body_parts: None,
            body: Some(Body {
                text: Some("唯一的原文\n> 更早的引用".into()),
                html: Some("<p>唯一的原文</p><script>x</script>".into()),
            }),
        }
    }

    #[test]
    fn recipients_are_prefilled() {
        let all = prefill(&original(), "me@x.com", ReplyKind::ReplyAll);
        assert_eq!(all.to, "\"发件 '人'\" <boss@x.com>");
        assert_eq!(all.cc, "b@x.com, c@x.com");
        assert!(parse_recipients(&all.to).is_ok());

        let mut list = original();
        list.reply_to = vec![contact("list@x.com")];
        let reply = prefill(&list, "me@x.com", ReplyKind::Reply);
        assert_eq!((reply.to.as_str(), reply.cc.as_str()), ("list@x.com", ""));

        let own = prefill(&original(), "boss@x.com", ReplyKind::Reply);
        assert_eq!(own.to, "Me@x.com, b@x.com");
        assert_eq!(prefill(&original(), "me@x.com", ReplyKind::Forward).to, "");
    }

    #[test]
    fn subject_prefix_is_not_repeated() {
        for (subject, expected) in [
            ("计划", "Re: 计划"),
            ("RE: 计划", "RE: 计划"),
            ("回复：计划", "回复：计划"),
            ("Fwd: 计划", "Re: Fwd: 计划"),
        ] {
            assert_eq!(reply_subject(subject, ReplyKind::Reply), expected);
        }
        assert_eq!(reply_subject("Re: a", ReplyKind::Forward), "Fwd: Re: a");
    }

    #[test]
    fn quote_appears_exactly_once() {
        let mut mail = Outgoing {
            text: "我的 <回复>".into(),
            ..Default::default()
        };
        append_quote(&mut mail, &original(), ReplyKind::Reply, Language::Zh);
        let html = mail.html.unwrap();
        assert_eq!(mail.text.matches("唯一的原文").count(), 1);
        assert_eq!(html.matches("唯一的原文").count(), 1);
        assert!(mail.text.contains("> 唯一的原文\n>> 更早的引用"));
        assert!(html.contains("我的 &lt;回复&gt;"));
        assert!(!html.contains("script"));
        assert_eq!(mail.in_reply_to.as_deref(), Some("m1@x"));
        assert_eq!(mail.references, ["m0@x", "m1@x"]);
    }

    #[test]
    fn forwarded_message_includes_the_original_headers() {
        let mut mail = Outgoing::default();
        append_quote(&mut mail, &original(), ReplyKind::Forward, Language::En);
        assert!(mail.text.contains("From: 发件 \"人\" <boss@x.com>"));
        assert!(mail.text.contains("Subject: 计划"));
        assert!(mail.in_reply_to.is_none());
    }

    #[test]
    fn prefilled_recipients_survive_editing() {
        let contacts: Vec<Contact> = ["李 四", "Doe, John", "O\\\"Brien", "a@b.c"]
            .into_iter()
            .map(|name| Contact {
                name: Some(name.into()),
                address: "x@example.com".into(),
            })
            .collect();
        let text = format_contacts(&contacts);
        assert!(
            text.starts_with("李 四 <x@example.com>, \"Doe, John\" <"),
            "{text}"
        );
        let parsed = parse_recipients(&text).unwrap();
        assert_eq!(parsed.len(), 4, "{parsed:?}");
        assert_eq!(parsed[..2], contacts[..2]);
    }
}
