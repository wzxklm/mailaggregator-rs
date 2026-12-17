use ma_mail::{Contact, Part, imap::Flags};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Value};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::StoreError;

#[derive(Clone, Debug, Default)]
pub struct NewMessage {
    pub uid: u32,
    pub flags: Flags,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Contact,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub reply_to: Vec<Contact>,
    pub subject: String,
    /// UTC 毫秒。
    pub date: i64,
    pub preview: String,
    pub body_parts: Option<BodyParts>,
    pub attachments: Vec<NewAttachment>,
}

/// 正文由哪些部分组成，打开邮件时据此下载。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BodyParts {
    pub text: Vec<Part>,
    pub html: Vec<Part>,
}

#[derive(Clone, Debug, Default)]
pub struct NewAttachment {
    pub part: String,
    pub file_name: String,
    pub content_type: String,
    pub encoding: String,
    pub size: u64,
    pub content_id: Option<String>,
    /// 只在正文中引用，不列为附件。
    pub inline: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageInfo {
    pub id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub from: Contact,
    pub to: Vec<Contact>,
    pub subject: String,
    pub date: i64,
    pub preview: String,
    pub is_read: bool,
    pub is_flagged: bool,
    pub has_attachments: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDetail {
    #[serde(flatten)]
    pub info: MessageInfo,
    pub cc: Vec<Contact>,
    pub reply_to: Vec<Contact>,
    pub attachments: Vec<AttachmentInfo>,
    #[serde(skip)]
    pub uid: u32,
    #[serde(skip)]
    pub message_id: Option<String>,
    #[serde(skip)]
    pub references: Vec<String>,
    #[serde(skip)]
    pub body_parts: Option<BodyParts>,
    /// `None` 表示正文尚未下载。
    #[serde(skip)]
    pub body: Option<Body>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Body {
    pub text: Option<String>,
    /// 未经净化的原始 HTML，显示前必须净化。
    pub html: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInfo {
    pub id: i64,
    pub file_name: String,
    pub content_type: String,
    pub size: u64,
    pub inline: bool,
    #[serde(skip)]
    pub message_id: i64,
    #[serde(skip)]
    pub part: String,
    #[serde(skip)]
    pub encoding: String,
    #[serde(skip)]
    pub content_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum Scope {
    /// 所有已启用账号的收件箱。
    Unified,
    /// 一个账号的收件箱。
    Account(i64),
    Folder(i64),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageQuery {
    pub scope: Scope,
    #[serde(default)]
    pub unread_only: bool,
    #[serde(default)]
    pub flagged_only: bool,
    /// 上一页最后一封的时间和编号。
    #[serde(default)]
    pub before: Option<(i64, i64)>,
    pub limit: u32,
}

const COLUMNS: &str = "m.id, f.account_id, m.folder_id, m.from_name, m.from_addr, m.to_addrs, \
     m.subject, m.date, m.preview, m.is_read, m.is_flagged, m.has_attachments";

pub fn list(conn: &Connection, query: &MessageQuery) -> Result<Vec<MessageInfo>, StoreError> {
    let mut sql = format!(
        "SELECT {COLUMNS} FROM messages m JOIN folders f ON f.id = m.folder_id
         JOIN accounts a ON a.id = f.account_id WHERE m.is_deleted = 0"
    );
    let mut values: Vec<Value> = Vec::new();
    match query.scope {
        Scope::Unified => sql.push_str(" AND f.role = 'inbox' AND a.enabled = 1"),
        Scope::Account(id) => {
            sql.push_str(" AND f.role = 'inbox' AND f.account_id = ?");
            values.push(id.into());
        }
        Scope::Folder(id) => {
            sql.push_str(" AND m.folder_id = ?");
            values.push(id.into());
        }
    }
    if query.unread_only {
        sql.push_str(" AND m.is_read = 0");
    }
    if query.flagged_only {
        sql.push_str(" AND m.is_flagged = 1");
    }
    if let Some((date, id)) = query.before {
        sql.push_str(" AND (m.date, m.id) < (?, ?)");
        values.extend([date.into(), id.into()]);
    }
    sql.push_str(" ORDER BY m.date DESC, m.id DESC LIMIT ?");
    values.push(i64::from(query.limit.min(500)).into());

    let mut statement = conn.prepare_cached(&sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), info_from_row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn info(conn: &Connection, id: i64) -> Result<MessageInfo, StoreError> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.id = ?1 AND m.is_deleted = 0"
        ),
        [id],
        info_from_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

pub fn detail(conn: &Connection, id: i64) -> Result<MessageDetail, StoreError> {
    let info = info(conn, id)?;
    let attachments = conn
        .prepare_cached(
            "SELECT id, file_name, content_type, size, inline, message_id, part, encoding,
             content_id FROM attachments WHERE message_id = ?1 ORDER BY id",
        )?
        .query_map([id], attachment_from_row)?
        .collect::<Result<_, _>>()?;
    Ok(conn.query_row(
        "SELECT cc_addrs, reply_to, uid, message_id, refs, body_parts, body_loaded, body_text,
         body_html FROM messages WHERE id = ?1",
        [id],
        |row| {
            let body = if row.get("body_loaded")? {
                Some(Body {
                    text: row.get("body_text")?,
                    html: row.get("body_html")?,
                })
            } else {
                None
            };
            Ok(MessageDetail {
                cc: json(row, "cc_addrs")?,
                reply_to: json(row, "reply_to")?,
                uid: row.get("uid")?,
                message_id: row.get("message_id")?,
                references: json(row, "refs")?,
                body_parts: row
                    .get::<_, Option<String>>("body_parts")?
                    .and_then(|text| serde_json::from_str(&text).ok()),
                body,
                attachments,
                info,
            })
        },
    )?)
}

pub fn attachment(conn: &Connection, id: i64) -> Result<AttachmentInfo, StoreError> {
    conn.query_row(
        "SELECT id, file_name, content_type, size, inline, message_id, part, encoding, content_id
         FROM attachments WHERE id = ?1",
        [id],
        attachment_from_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// 本地保存的编号和标志，编号不小于 `from`。
pub fn known(conn: &Connection, folder: i64, from: u32) -> Result<Vec<(u32, Flags)>, StoreError> {
    let rows = conn
        .prepare_cached(
            "SELECT uid, is_read, is_flagged, is_deleted FROM messages
             WHERE folder_id = ?1 AND uid >= ?2",
        )?
        .query_map(params![folder, from], |row| {
            Ok((
                row.get(0)?,
                Flags {
                    seen: row.get(1)?,
                    flagged: row.get(2)?,
                    deleted: row.get(3)?,
                },
            ))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// 保存一封新邮件。已经存在时不覆盖，返回 `None`。
pub fn insert(
    conn: &Connection,
    folder: i64,
    message: &NewMessage,
) -> Result<Option<i64>, StoreError> {
    let has_attachments = message.attachments.iter().any(|a| !a.inline);
    let body_parts = message.body_parts.as_ref().map(to_json).transpose()?;
    let inserted = conn
        .prepare_cached(
            "INSERT INTO messages (folder_id, uid, message_id, in_reply_to, refs, from_name,
             from_addr, to_addrs, cc_addrs, reply_to, subject, date, preview, is_read, is_flagged,
             is_deleted, has_attachments, body_parts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
             ?18) ON CONFLICT (folder_id, uid) DO NOTHING",
        )?
        .execute(params![
            folder,
            message.uid,
            message.message_id,
            message.in_reply_to,
            to_json(&message.references)?,
            message.from.name,
            message.from.address,
            to_json(&message.to)?,
            to_json(&message.cc)?,
            to_json(&message.reply_to)?,
            message.subject,
            message.date,
            message.preview,
            message.flags.seen,
            message.flags.flagged,
            message.flags.deleted,
            has_attachments,
            body_parts,
        ])?;
    if inserted == 0 {
        return Ok(None);
    }
    let id = conn.last_insert_rowid();
    insert_attachments(conn, id, &message.attachments)?;
    Ok(Some(id))
}

fn insert_attachments(
    conn: &Connection,
    message: i64,
    attachments: &[NewAttachment],
) -> Result<(), StoreError> {
    let mut statement = conn.prepare_cached(
        "INSERT INTO attachments (message_id, part, file_name, content_type, encoding, size,
         content_id, inline) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for a in attachments {
        statement.execute(params![
            message,
            a.part,
            a.file_name,
            a.content_type,
            a.encoding,
            a.size as i64,
            a.content_id,
            a.inline
        ])?;
    }
    Ok(())
}

/// 保存下载好的正文。`attachments` 用于结构来自整封原文的情况。
pub fn set_body(
    conn: &Connection,
    id: i64,
    body: &Body,
    preview: &str,
    attachments: Option<&[NewAttachment]>,
) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE messages SET body_loaded = 1, body_text = ?2, body_html = ?3,
         preview = CASE WHEN preview = '' THEN ?4 ELSE preview END WHERE id = ?1",
        params![id, body.text, body.html, preview],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    if let Some(attachments) = attachments {
        conn.execute("DELETE FROM attachments WHERE message_id = ?1", [id])?;
        insert_attachments(conn, id, attachments)?;
        conn.execute(
            "UPDATE messages SET has_attachments = ?2 WHERE id = ?1",
            params![id, attachments.iter().any(|a| !a.inline)],
        )?;
    }
    Ok(())
}

pub fn set_flags(conn: &Connection, folder: i64, uid: u32, flags: Flags) -> Result<(), StoreError> {
    conn.prepare_cached(
        "UPDATE messages SET is_read = ?3, is_flagged = ?4, is_deleted = ?5
         WHERE folder_id = ?1 AND uid = ?2",
    )?
    .execute(params![
        folder,
        uid,
        flags.seen,
        flags.flagged,
        flags.deleted
    ])?;
    Ok(())
}

/// 修改一封邮件的已读或星标状态。`None` 表示不变。
pub fn mark(
    conn: &Connection,
    id: i64,
    seen: Option<bool>,
    flagged: Option<bool>,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "UPDATE messages SET is_read = coalesce(?2, is_read),
         is_flagged = coalesce(?3, is_flagged) WHERE id = ?1",
    )?
    .execute(params![id, seen, flagged])?;
    Ok(())
}

pub fn mark_deleted(conn: &Connection, folder: i64, uids: &[u32]) -> Result<(), StoreError> {
    let mut statement = conn
        .prepare_cached("UPDATE messages SET is_deleted = 1 WHERE folder_id = ?1 AND uid = ?2")?;
    for uid in uids {
        statement.execute(params![folder, uid])?;
    }
    Ok(())
}

pub fn remove(conn: &Connection, folder: i64, uids: &[u32]) -> Result<(), StoreError> {
    let mut statement =
        conn.prepare_cached("DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
    for uid in uids {
        statement.execute(params![folder, uid])?;
    }
    Ok(())
}

/// 清空文件夹。只在服务器重新编号（UIDVALIDITY 变化）时使用。
pub fn clear(conn: &Connection, folder: i64) -> Result<(), StoreError> {
    conn.execute("DELETE FROM messages WHERE folder_id = ?1", [folder])?;
    Ok(())
}

/// 按文件夹分组的邮件：`(文件夹, [(编号, UID)])`。
pub type Located = Vec<(i64, Vec<(i64, u32)>)>;

/// 把界面给出的编号按文件夹分组。
/// 已经不存在的邮件被忽略。
pub fn locate(conn: &Connection, ids: &[i64]) -> Result<Located, StoreError> {
    let mut statement = conn.prepare_cached("SELECT folder_id, uid FROM messages WHERE id = ?1")?;
    let mut groups = Located::new();
    for id in ids {
        let found: Option<(i64, u32)> = statement
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((folder, uid)) = found else {
            continue;
        };
        match groups.iter_mut().find(|(known, _)| *known == folder) {
            Some((_, items)) => items.push((*id, uid)),
            None => groups.push((folder, vec![(*id, uid)])),
        }
    }
    Ok(groups)
}

fn info_from_row(row: &Row<'_>) -> rusqlite::Result<MessageInfo> {
    Ok(MessageInfo {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        folder_id: row.get("folder_id")?,
        from: Contact {
            name: row.get("from_name")?,
            address: row.get("from_addr")?,
        },
        to: json(row, "to_addrs")?,
        subject: row.get("subject")?,
        date: row.get("date")?,
        preview: row.get("preview")?,
        is_read: row.get("is_read")?,
        is_flagged: row.get("is_flagged")?,
        has_attachments: row.get("has_attachments")?,
    })
}

fn attachment_from_row(row: &Row<'_>) -> rusqlite::Result<AttachmentInfo> {
    Ok(AttachmentInfo {
        id: row.get("id")?,
        file_name: row.get("file_name")?,
        content_type: row.get("content_type")?,
        size: row.get::<_, i64>("size")? as u64,
        inline: row.get("inline")?,
        message_id: row.get("message_id")?,
        part: row.get("part")?,
        encoding: row.get("encoding")?,
        content_id: row.get("content_id")?,
    })
}

fn json<T: DeserializeOwned + Default>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    let text: String = row.get(column)?;
    Ok(serde_json::from_str(&text).unwrap_or_default())
}

fn to_json<T: Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|_| StoreError::InvalidValue)
}

#[cfg(test)]
mod tests {
    use ma_mail::imap::{Folder, FolderRole};

    use super::*;
    use crate::{Cursor, Db, accounts, folders};

    fn folder(path: &str, role: Option<FolderRole>) -> Folder {
        Folder {
            path: path.into(),
            name: path.into(),
            delimiter: Some('/'),
            role,
            selectable: true,
        }
    }

    fn message(uid: u32, date: i64) -> NewMessage {
        NewMessage {
            uid,
            date,
            subject: format!("s{uid}"),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn listing_paging_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        db.write(|txn| {
            let account = accounts::insert(txn, "a@example.com", &accounts::tests::sample())?;
            let list = [
                folder("INBOX", Some(FolderRole::Inbox)),
                folder("Old", None),
            ];
            assert!(folders::replace(txn, account, &list, true)?);
            assert!(!folders::replace(txn, account, &list, true)?);
            let inbox = folders::by_role(txn, account, FolderRole::Inbox)?
                .unwrap()
                .id;

            for uid in 1..=5 {
                // 两封时间相同，分页不能丢失或重复。
                let mut m = message(uid, i64::from(uid / 2));
                m.flags.deleted = uid == 5;
                m.flags.seen = uid == 1;
                assert!(insert(txn, inbox, &m)?.is_some());
                assert!(insert(txn, inbox, &m)?.is_none());
            }
            assert_eq!(folders::get(txn, inbox)?.unread, 3);
            let mut query = MessageQuery {
                scope: Scope::Unified,
                unread_only: false,
                flagged_only: false,
                before: None,
                limit: 2,
            };
            let mut seen = Vec::new();
            loop {
                let page = list_subjects(txn, &mut query)?;
                if page.is_empty() {
                    break;
                }
                seen.extend(page);
            }
            assert_eq!(seen, ["s4", "s3", "s2", "s1"]);

            // 列表不完整时不删除文件夹。
            folders::replace(txn, account, &list[..1], false)?;
            assert_eq!(folders::list(txn, account)?.len(), 2);
            folders::replace(txn, account, &list[..1], true)?;
            assert_eq!(folders::list(txn, account)?.len(), 1);

            folders::set_cursor(
                txn,
                inbox,
                &Cursor {
                    window_start: Some(9),
                    highest_modseq: Some(7),
                    ..Default::default()
                },
            )?;
            assert!(folders::get(txn, inbox)?.has_more);
            assert_eq!(folders::cursor(txn, inbox)?.highest_modseq, Some(7));
            Ok(())
        })
        .await
        .unwrap();
    }

    fn list_subjects(
        conn: &Connection,
        query: &mut MessageQuery,
    ) -> Result<Vec<String>, StoreError> {
        let page = list(conn, query)?;
        if let Some(last) = page.last() {
            query.before = Some((last.date, last.id));
        }
        Ok(page.into_iter().map(|m| m.subject).collect())
    }
}
