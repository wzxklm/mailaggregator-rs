//! 邮件的 MIME 结构：哪些部分是正文，哪些是附件。

use io_imap::types::{
    body::{BodyStructure, Disposition, SpecificFields},
    core::{IString, NString},
};
use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// IMAP 的部分编号，例如 `1.2`。
    pub path: String,
    /// 小写的 `类型/子类型`。
    pub content_type: String,
    pub charset: Option<String>,
    pub encoding: String,
    /// 传输编码后的字节数。
    pub size: u32,
    pub file_name: Option<String>,
    pub content_id: Option<String>,
    pub attachment: bool,
}

impl Part {
    pub fn is_html(&self) -> bool {
        self.content_type == "text/html"
    }

    /// 估算解码后的大小，用于显示。
    pub fn decoded_size(&self) -> u64 {
        let size = u64::from(self.size);
        if self.encoding.eq_ignore_ascii_case("base64") {
            // 每行 76 个字符后有换行。
            size * 76 / 78 * 3 / 4
        } else {
            size
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Structure {
    /// 纯文本显示时依次拼接的部分。
    pub text: Vec<Part>,
    /// HTML 显示时依次拼接的部分，其中可能混有纯文本。
    pub html: Vec<Part>,
    /// 其余部分，包括正文引用的内嵌图片。
    pub attachments: Vec<Part>,
}

impl Structure {
    pub(crate) fn from_imap(root: &BodyStructure<'_>) -> Self {
        let mut structure = Self::default();
        structure.walk(root, "", Context::Mixed);
        structure
    }

    /// 是否有用户能看到的附件。正文引用的图片不算。
    pub fn has_attachments(&self) -> bool {
        self.attachments.iter().any(|part| !is_embedded(part))
    }

    /// 用于生成摘要的部分。
    pub fn preview_part(&self) -> Option<&Part> {
        self.text.first().or(self.html.first())
    }

    fn walk(&mut self, node: &BodyStructure<'_>, prefix: &str, context: Context) {
        match node {
            BodyStructure::Multi {
                bodies, subtype, ..
            } => {
                let context = match lower(subtype).as_str() {
                    "alternative" => Context::Alternative,
                    // 只有第一个子部分是正文；alternative 里的 related 仍然是二选一。
                    "related" | "mixed" | "signed" | "report"
                        if context == Context::Alternative =>
                    {
                        Context::Alternative
                    }
                    _ => Context::Mixed,
                };
                for (index, child) in bodies.as_ref().iter().enumerate() {
                    let path = if prefix.is_empty() {
                        (index + 1).to_string()
                    } else {
                        format!("{prefix}.{}", index + 1)
                    };
                    self.walk(child, &path, context);
                }
            }
            BodyStructure::Single {
                body,
                extension_data,
            } => {
                let disposition = extension_data.as_ref().and_then(|data| data.tail.as_ref());
                let part = leaf(
                    body,
                    disposition,
                    if prefix.is_empty() { "1" } else { prefix },
                );
                self.place(part, context);
            }
        }
    }

    fn place(&mut self, part: Part, context: Context) {
        let is_body = !part.attachment
            && part.file_name.is_none()
            && matches!(part.content_type.as_str(), "text/plain" | "text/html");
        match (is_body, context, part.is_html()) {
            (false, ..) => self.attachments.push(part),
            (true, Context::Alternative, true) => self.html.push(part),
            (true, Context::Alternative, false) => self.text.push(part),
            (true, Context::Mixed, _) => {
                self.text.push(part.clone());
                self.html.push(part);
            }
        }
    }
}

/// 正文通过 `cid:` 引用的部分，不单独列为附件。
pub fn is_embedded(part: &Part) -> bool {
    !part.attachment && part.content_id.is_some() && part.content_type.starts_with("image/")
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Context {
    Mixed,
    Alternative,
}

fn leaf(
    body: &io_imap::types::body::Body<'_>,
    disposition: Option<&Disposition<'_>>,
    path: &str,
) -> Part {
    let basic = &body.basic;
    let content_type = match &body.specific {
        SpecificFields::Basic { r#type, subtype } => {
            format!("{}/{}", lower(r#type), lower(subtype))
        }
        SpecificFields::Message { .. } => "message/rfc822".into(),
        SpecificFields::Text { subtype, .. } => format!("text/{}", lower(subtype)),
    };
    let disposition = disposition.and_then(|d| d.disposition.as_ref());
    let file_name = disposition
        .and_then(|(_, parameters)| parameter(parameters, "filename"))
        .or_else(|| parameter(&basic.parameter_list, "name"));
    Part {
        path: path.to_owned(),
        content_type,
        charset: parameter(&basic.parameter_list, "charset"),
        encoding: lower(&basic.content_transfer_encoding),
        size: basic.size,
        file_name,
        content_id: nstring(&basic.id)
            .map(|id| id.trim().trim_matches(['<', '>']).to_owned())
            .filter(|id| !id.is_empty()),
        attachment: disposition.is_some_and(|(kind, _)| lower(kind) == "attachment"),
    }
}

/// 取出参数值。文件名有多种编码写法（RFC 2047、RFC 2231 及其分段形式），
/// 还原成邮件头后交给 MIME 解析器统一处理。
fn parameter(parameters: &[(IString<'_>, IString<'_>)], name: &str) -> Option<String> {
    let mut header = b"Content-Disposition: attachment".to_vec();
    let mut found = false;
    for (key, value) in parameters {
        let key = lower(key);
        let base = key.split('*').next().unwrap_or_default();
        if base != name || !key.bytes().all(|b| b.is_ascii_graphic()) {
            continue;
        }
        found = true;
        header.extend_from_slice(format!(";\r\n {key}=").as_bytes());
        if key.ends_with('*') {
            header.extend(value.as_ref().iter().filter(|b| b.is_ascii_graphic()));
        } else {
            header.push(b'"');
            for byte in value.as_ref() {
                match byte {
                    b'"' | b'\\' => header.extend([b'\\', *byte]),
                    b'\r' | b'\n' => {}
                    _ => header.push(*byte),
                }
            }
            header.push(b'"');
        }
    }
    if !found {
        return None;
    }
    header.extend_from_slice(b"\r\n\r\n");
    let header = match std::str::from_utf8(&header) {
        Ok(_) => header,
        Err(_) => encoding_rs::GB18030.decode(&header).0.into_owned().into(),
    };
    let message = MessageParser::default().parse(&header)?;
    let root = message.root();
    let value = root.content_disposition()?.attribute(name)?.trim();
    (!value.is_empty()).then(|| value.chars().filter(|c| !c.is_control()).collect())
}

fn lower(value: &IString<'_>) -> String {
    String::from_utf8_lossy(value.as_ref()).to_ascii_lowercase()
}

fn nstring(value: &NString<'_>) -> Option<String> {
    let value = value.0.as_ref()?;
    Some(String::from_utf8_lossy(value.as_ref()).into_owned())
}
