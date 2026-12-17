//! 单个文件夹的同步。
//!
//! 做法是对服务器和本地的邮件编号求差，而不是比较邮件数量：
//! 数量不变时也可能同时有删除和新到的邮件。
//!
//! 本地邮件只在取得服务器完整的编号列表之后才会删除；
//! 任何一步出错都直接返回，同步位置保持不变，下次从头比对。

use std::collections::{BTreeMap, HashMap, HashSet};

use ma_mail::{
    Part,
    imap::{Flags, ImapError, ImapSession, Selected, Summary},
    mime,
    structure::is_embedded,
};
use ma_store::{
    BodyParts, Cursor, Db, FolderInfo, MessageInfo, NewAttachment, NewMessage, folders, messages,
};

use crate::EngineError;

/// 首次同步的时间范围。
const INITIAL_DAYS: u64 = 30;
/// 首次同步的邮件数下限和上限：很久没有来信时也能看到一些，
/// 来信很多时不会长时间占用网络。
const INITIAL_MIN: usize = 50;
const INITIAL_MAX: usize = 1000;
/// 每次“加载更早邮件”的数量。
const OLDER: usize = 50;
const BATCH: usize = 50;
const TEXT_PREVIEW: u32 = 2 * 1024;
/// HTML 开头常有大段样式，需要多取一些才能见到正文。
const HTML_PREVIEW: u32 = 16 * 1024;
const DAY: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub changed: bool,
    /// 需要通知用户的新邮件。
    pub arrived: Vec<MessageInfo>,
}

/// 同步一个文件夹。返回 `false` 表示提前让出，需要再次同步。
///
/// 每保存一批邮件调用一次 `on_batch`，它返回 `true` 时提前结束。
/// `report` 在出错时也记录着已经完成的部分。
pub(crate) async fn sync_folder(
    session: &mut ImapSession,
    db: &Db,
    folder: &FolderInfo,
    report: &mut Report,
    mut on_batch: impl FnMut() -> bool,
) -> Result<bool, EngineError> {
    let id = folder.id;
    let selected = session.select(&folder.path).await?;
    // 没有 UIDVALIDITY 就无法判断编号是否还指向同一封邮件。
    let validity = selected.uid_validity.ok_or(ImapError::Incomplete)?;

    let mut cursor = db.read(move |conn| folders::cursor(conn, id)).await?;
    if cursor.is_current(&selected) {
        return Ok(true);
    }
    if cursor.uid_validity.is_some_and(|known| known != validity) {
        tracing::info!(folder = id, "服务器已重新编号，重新同步文件夹");
        cursor = Cursor::default();
        report.changed = true;
        db.write(move |txn| {
            messages::clear(txn, id)?;
            folders::set_cursor(txn, id, &Cursor::default())
        })
        .await?;
    }

    let start = match cursor.window_start {
        Some(start) => start,
        None => {
            let start = initial_start(session, &selected).await?;
            cursor.uid_validity = Some(validity);
            cursor.window_start = Some(start);
            // 先记下起点：中途让出后继续时，范围不会改变。
            db.write(move |txn| folders::set_cursor(txn, id, &cursor))
                .await?;
            start
        }
    };

    let remote = session.uids_from(start, selected.exists).await?;
    let known: HashMap<u32, Flags> = db
        .read(move |conn| messages::known(conn, id, start))
        .await?
        .into_iter()
        .collect();
    let remote_set: HashSet<u32> = remote.iter().copied().collect();
    let gone: Vec<u32> = known
        .keys()
        .copied()
        .filter(|uid| !remote_set.contains(uid))
        .collect();
    if !gone.is_empty() {
        report.changed = true;
        db.write(move |txn| messages::remove(txn, id, &gone))
            .await?;
    }

    // 从新到旧，用户最先看到最近的邮件。
    let missing: Vec<u32> = remote
        .iter()
        .rev()
        .copied()
        .filter(|uid| !known.contains_key(uid))
        .collect();
    // 首次同步的邮件不算新邮件。
    let threshold = cursor
        .uid_next
        .or_else(|| known.keys().max().map(|uid| uid.saturating_add(1)));
    for batch in missing.chunks(BATCH) {
        let inserted = fetch_batch(session, db, id, batch).await?;
        report.changed |= !inserted.is_empty();
        report
            .arrived
            .extend(inserted.into_iter().filter_map(|(uid, flags, info)| {
                let is_new = threshold.is_some_and(|threshold| uid >= threshold);
                (is_new && !flags.seen && !flags.deleted).then_some(info)
            }));
        if on_batch() {
            return Ok(false);
        }
    }

    if !known.is_empty()
        && cursor
            .highest_modseq
            .is_none_or(|known| Some(known) != selected.highest_modseq)
    {
        // 两边都有序号时只取此后变化的，否则比对全部。
        let since = cursor
            .highest_modseq
            .filter(|_| selected.highest_modseq.is_some());
        let changes: Vec<(u32, Flags)> = session
            .flags_from(start, since)
            .await?
            .into_iter()
            .filter(|(uid, flags)| known.get(uid).is_some_and(|old| old != flags))
            .collect();
        if !changes.is_empty() {
            report.changed = true;
            db.write(move |txn| {
                changes
                    .iter()
                    .try_for_each(|(uid, flags)| messages::set_flags(txn, id, *uid, *flags))
            })
            .await?;
        }
    }

    let cursor = Cursor {
        uid_validity: Some(validity),
        uid_next: selected.uid_next,
        highest_modseq: selected.highest_modseq,
        exists: Some(selected.exists),
        window_start: Some(start),
    };
    db.write(move |txn| folders::set_cursor(txn, id, &cursor))
        .await?;
    Ok(true)
}

/// 首次同步从哪个编号开始。
///
/// 空文件夹也必须得到确定的起点，否则以后到达的邮件不会被发现。
async fn initial_start(session: &mut ImapSession, selected: &Selected) -> Result<u32, EngineError> {
    let all = session.uids_from(1, selected.exists).await?;
    let recent = match all.len() > INITIAL_MIN {
        true => session.uids_within(INITIAL_DAYS).await?.len(),
        false => all.len(),
    };
    let count = recent.clamp(INITIAL_MIN, INITIAL_MAX);
    Ok(match all.len().checked_sub(count) {
        Some(index) if index > 0 => all[index],
        _ => 1,
    })
}

/// 加载窗口之前的邮件。返回是否有新增。
pub(crate) async fn load_older(
    session: &mut ImapSession,
    db: &Db,
    folder: &FolderInfo,
) -> Result<bool, EngineError> {
    let id = folder.id;
    let selected = session.select(&folder.path).await?;
    let mut cursor = db.read(move |conn| folders::cursor(conn, id)).await?;
    let Some(start) = cursor.window_start else {
        return Ok(false);
    };
    if cursor.uid_validity != selected.uid_validity {
        return Err(EngineError::Stale);
    }
    let older = session.uids_before(start).await?;
    let skip = older.len().saturating_sub(OLDER);
    let mut wanted = older[skip..].to_vec();
    wanted.reverse();
    let mut added = false;
    for batch in wanted.chunks(BATCH) {
        added |= !fetch_batch(session, db, id, batch).await?.is_empty();
    }
    cursor.window_start = Some(if skip == 0 {
        1
    } else {
        wanted.last().copied().unwrap_or(1)
    });
    db.write(move |txn| folders::set_cursor(txn, id, &cursor))
        .await?;
    Ok(added)
}

async fn fetch_batch(
    session: &mut ImapSession,
    db: &Db,
    folder: i64,
    uids: &[u32],
) -> Result<Vec<(u32, Flags, MessageInfo)>, EngineError> {
    let summaries = session.summaries(uids).await?;
    if summaries.len() < uids.len() {
        // 多半是刚被其他设备删除。
        let count = uids.len() - summaries.len();
        tracing::warn!(folder, count, "部分邮件未能取得");
    }
    let previews = previews(session, &summaries).await?;
    let records: Vec<NewMessage> = summaries
        .into_iter()
        .map(|summary| {
            let preview = previews.get(&summary.uid).cloned().unwrap_or_default();
            to_record(summary, preview)
        })
        .collect();
    let inserted = db
        .write(move |txn| {
            let mut inserted = Vec::new();
            for record in &records {
                if let Some(id) = messages::insert(txn, folder, record)? {
                    // 已标记删除的邮件不显示，也就没有列表信息。
                    if !record.flags.deleted {
                        inserted.push((record.uid, record.flags, messages::info(txn, id)?));
                    }
                }
            }
            Ok(inserted)
        })
        .await?;
    Ok(inserted)
}

/// 摘要只影响显示，服务器拒绝时留空即可。
async fn previews(
    session: &mut ImapSession,
    summaries: &[Summary],
) -> Result<HashMap<u32, String>, EngineError> {
    let mut groups: BTreeMap<(&str, bool), Vec<(u32, &Part)>> = BTreeMap::new();
    for summary in summaries {
        let part = summary.structure.as_ref().and_then(|s| s.preview_part());
        if let Some(part) = part {
            let key = (part.path.as_str(), part.is_html());
            groups.entry(key).or_default().push((summary.uid, part));
        }
    }
    let mut previews = HashMap::new();
    for ((path, html), items) in groups {
        let uids: Vec<u32> = items.iter().map(|(uid, _)| *uid).collect();
        let limit = if html { HTML_PREVIEW } else { TEXT_PREVIEW };
        let bodies = match session.parts(&uids, path, Some(limit)).await {
            Ok(bodies) => bodies,
            Err(ImapError::Rejected(_) | ImapError::Incomplete) => continue,
            Err(err) => return Err(err.into()),
        };
        for (uid, part) in items {
            if let Some(body) = bodies.get(&uid) {
                let text = mime::decode_text(part, body);
                previews.insert(uid, mime::preview(&text, html));
            }
        }
    }
    Ok(previews)
}

fn to_record(summary: Summary, preview: String) -> NewMessage {
    let date = display_date(summary.headers.date, summary.received);
    let headers = summary.headers;
    let (body_parts, attachments) = match summary.structure {
        Some(structure) => {
            let attachments = structure
                .attachments
                .iter()
                .map(|part| new_attachment(part, part.path.clone(), part.decoded_size()))
                .collect();
            let parts = BodyParts {
                text: structure.text,
                html: structure.html,
            };
            (Some(parts), attachments)
        }
        None => (None, Vec::new()),
    };
    NewMessage {
        uid: summary.uid,
        flags: summary.flags,
        message_id: headers.message_id,
        in_reply_to: headers.in_reply_to.into_iter().next(),
        references: headers.references,
        from: headers.from.unwrap_or_default(),
        to: headers.to,
        cc: headers.cc,
        reply_to: headers.reply_to,
        subject: headers.subject,
        date,
        preview,
        body_parts,
        attachments,
    }
}

pub(crate) fn new_attachment(part: &Part, path: String, size: u64) -> NewAttachment {
    NewAttachment {
        part: path,
        file_name: part
            .file_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| default_name(&part.content_type).to_owned()),
        content_type: part.content_type.clone(),
        encoding: part.encoding.clone(),
        size,
        content_id: part.content_id.clone(),
        inline: is_embedded(part),
    }
}

fn default_name(content_type: &str) -> &'static str {
    match content_type {
        "message/rfc822" => "message.eml",
        "text/plain" => "text.txt",
        "text/html" => "page.html",
        "text/calendar" => "invite.ics",
        "image/png" => "image.png",
        "image/jpeg" => "image.jpg",
        "image/gif" => "image.gif",
        "application/pdf" => "document.pdf",
        _ => "attachment",
    }
}

/// 邮件自称的时间可以随意填写，明显晚于收件时间时不予采用，
/// 否则垃圾邮件可以让自己一直排在最前面。
fn display_date(claimed: Option<i64>, received: Option<i64>) -> i64 {
    match (claimed, received) {
        (Some(claimed), Some(received)) if claimed <= received + DAY => claimed,
        (_, Some(received)) => received,
        (Some(claimed), None) => claimed,
        (None, None) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implausible_dates_fall_back_to_the_received_time() {
        assert_eq!(display_date(Some(5), Some(10)), 5);
        assert_eq!(display_date(Some(10 + DAY + 1), Some(10)), 10);
        assert_eq!(display_date(None, Some(10)), 10);
        assert_eq!(display_date(Some(7), None), 7);
    }
}
