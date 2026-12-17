use std::{collections::BTreeMap, num::NonZeroU32, num::NonZeroU64};

use io_imap::{
    client::ImapClientAsync,
    rfc3501::{fetch::ImapMessageFetchOptions, search::ImapMessageSearchOptions},
    send::ImapFetchPartial,
    types::{
        command::FetchModifier,
        core::{AString, Vec1},
        fetch::{MessageDataItem, MessageDataItemName, Part as PartPath, Section},
        flag::{Flag as ImapFlag, FlagFetch},
        search::SearchKey,
        sequence::SequenceSet,
    },
};
use mail_parser::MessageParser;

use super::{ImapError, ImapSession};
use crate::{Headers, Structure};

const HEADER_FIELDS: &[&str] = &[
    "Date",
    "From",
    "To",
    "Cc",
    "Reply-To",
    "Subject",
    "Message-ID",
    "In-Reply-To",
    "References",
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    /// 已标记删除但尚未清除。
    pub deleted: bool,
}

/// 列表中显示一封邮件所需的信息，不含正文。
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub uid: u32,
    pub flags: Flags,
    /// 服务器收到邮件的时间，UTC 毫秒。
    pub received: Option<i64>,
    pub size: u32,
    pub headers: Headers,
    /// 服务器给出的结构无法解析时为 `None`，需要取整封邮件自行解析。
    pub structure: Option<Structure>,
}

impl ImapSession {
    /// 当前文件夹中编号不小于 `start` 的全部邮件。
    ///
    /// 调用者会据此删除本地邮件，因此结果必须完整：
    /// 响应中有任何无法解析的内容，或结果与文件夹的邮件数矛盾，都返回错误。
    pub async fn uids_from(&mut self, start: u32, exists: u32) -> Result<Vec<u32>, ImapError> {
        let start = start.max(1);
        let range = sequence(&format!("{start}:*"))?;
        let mut uids = self.search(vec![SearchKey::Uid(range)]).await?;
        // `*` 是最大的编号，因此只要文件夹不空，结果就至少有一封。
        // 空结果意味着服务器不遵守这条规则，改为查询全部。
        if uids.is_empty() && exists > 0 {
            uids = self.search(vec![SearchKey::All]).await?;
            if uids.is_empty() {
                return Err(ImapError::Incomplete);
            }
        }
        uids.retain(|uid| *uid >= start);
        Ok(uids)
    }

    /// 编号小于 `before` 的邮件。
    pub async fn uids_before(&mut self, before: u32) -> Result<Vec<u32>, ImapError> {
        if before <= 1 {
            return Ok(Vec::new());
        }
        let range = sequence(&format!("1:{}", before - 1))?;
        self.search(vec![SearchKey::Uid(range)]).await
    }

    /// 服务器在 `days` 天内收到的邮件。
    pub async fn uids_within(&mut self, days: u64) -> Result<Vec<u32>, ImapError> {
        // 日期按服务器时区计算，多取一天避免遗漏。
        let date = chrono::Utc::now().date_naive() - chrono::Days::new(days + 1);
        let date = date.try_into().map_err(|_| ImapError::Incomplete)?;
        self.search(vec![SearchKey::Since(date)]).await
    }

    /// 按 Message-ID 查找，用于避免重复保存已发送邮件。
    pub async fn uids_by_message_id(&mut self, id: &str) -> Result<Vec<u32>, ImapError> {
        let field = AString::try_from("Message-ID").map_err(|_| ImapError::Incomplete)?;
        let value = AString::try_from(id.to_owned()).map_err(|_| ImapError::Incomplete)?;
        self.search(vec![SearchKey::Header(field, value)]).await
    }

    pub(super) async fn search(
        &mut self,
        criteria: Vec<SearchKey<'static>>,
    ) -> Result<Vec<u32>, ImapError> {
        let criteria = Vec1::try_from(criteria).map_err(|_| ImapError::Incomplete)?;
        let options = ImapMessageSearchOptions { uid: true };
        let output = self
            .command(async |c| c.search(criteria, options).await)
            .await?;
        if !output.skipped.is_empty() {
            return Err(ImapError::Incomplete);
        }
        let mut uids: Vec<u32> = output.data.into_iter().map(NonZeroU32::get).collect();
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// 编号不小于 `start` 的邮件标志。给出 `changed_since` 时只返回此后有变化的。
    ///
    /// 结果只用来更新标志，不能用来判断邮件是否存在。
    pub async fn flags_from(
        &mut self,
        start: u32,
        changed_since: Option<u64>,
    ) -> Result<Vec<(u32, Flags)>, ImapError> {
        let set = sequence(&format!("{}:*", start.max(1)))?;
        let items = vec![MessageDataItemName::Uid, MessageDataItemName::Flags];
        let modifiers = changed_since
            .and_then(NonZeroU64::new)
            .map(FetchModifier::ChangedSince)
            .into_iter()
            .collect();
        let (messages, _) = self.fetch(set, items, modifiers).await?;
        Ok(messages
            .into_values()
            .filter_map(|items| {
                let uid = uid_of(&items)?;
                let flags = items.iter().find_map(|item| match item {
                    MessageDataItem::Flags(flags) => Some(parse_flags(flags)),
                    _ => None,
                })?;
                (uid >= start).then_some((uid, flags))
            })
            .collect())
    }

    /// 批量取得摘要信息。期间被删除的邮件不会出现在结果中。
    pub async fn summaries(&mut self, uids: &[u32]) -> Result<Vec<Summary>, ImapError> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let mut found = self.fetch_summaries(uids, true).await?;
        if found.1 {
            // 有的服务器对畸形邮件会给出无法解析的结构，连累整条响应被丢弃。
            let known: Vec<u32> = found.0.iter().map(|s| s.uid).collect();
            let missing: Vec<u32> = uids
                .iter()
                .copied()
                .filter(|uid| !known.contains(uid))
                .collect();
            if !missing.is_empty() {
                found
                    .0
                    .extend(self.fetch_summaries(&missing, false).await?.0);
            }
        }
        Ok(found.0)
    }

    async fn fetch_summaries(
        &mut self,
        uids: &[u32],
        with_structure: bool,
    ) -> Result<(Vec<Summary>, bool), ImapError> {
        let fields = HEADER_FIELDS
            .iter()
            .filter_map(|name| AString::try_from(*name).ok())
            .collect::<Vec<_>>();
        let fields = Vec1::try_from(fields).map_err(|_| ImapError::Incomplete)?;
        let mut items = vec![
            MessageDataItemName::Uid,
            MessageDataItemName::Flags,
            MessageDataItemName::InternalDate,
            MessageDataItemName::Rfc822Size,
            MessageDataItemName::BodyExt {
                section: Some(Section::HeaderFields(None, fields)),
                partial: None,
                peek: true,
            },
        ];
        if with_structure {
            items.push(MessageDataItemName::BodyStructure);
        }
        let (messages, failures) = self.fetch(uid_set(uids)?, items, Vec::new()).await?;
        let mut summaries = Vec::with_capacity(messages.len());
        for (seq, items) in messages {
            // 服务器可能主动附带其他邮件的标志变化，没有邮件头的不是所求结果。
            let Some(uid) = uid_of(&items).filter(|uid| uids.contains(uid)) else {
                continue;
            };
            let mut summary = Summary {
                uid,
                ..Default::default()
            };
            let mut has_headers = false;
            for item in &items {
                match item {
                    MessageDataItem::Flags(flags) => summary.flags = parse_flags(flags),
                    MessageDataItem::InternalDate(date) => {
                        summary.received = Some(date.as_ref().timestamp_millis());
                    }
                    MessageDataItem::Rfc822Size(size) => summary.size = *size,
                    MessageDataItem::BodyStructure(body) | MessageDataItem::Body(body) => {
                        summary.structure = Some(Structure::from_imap(body));
                    }
                    MessageDataItem::BodyExt { data, .. } => {
                        let raw = data.0.as_ref().map_or(&[][..], |d| d.as_ref());
                        summary.headers = Headers::parse(raw);
                        has_headers = true;
                    }
                    _ => {}
                }
            }
            if summary.received.is_none() {
                summary.received =
                    failures
                        .partial
                        .iter()
                        .find(|p| p.seq == seq)
                        .and_then(|partial| {
                            let item = partial
                                .failed
                                .iter()
                                .find(|item| item.name.eq_ignore_ascii_case("INTERNALDATE"))?;
                            lenient_date(item.raw.declassify())
                        });
            }
            if has_headers {
                summaries.push(summary);
            }
        }
        Ok((summaries, failures.any))
    }

    /// 取得一个部分的原始内容（尚未解码）。`limit` 只取开头若干字节。
    pub async fn part(
        &mut self,
        uid: u32,
        path: &str,
        limit: Option<u32>,
    ) -> Result<Vec<u8>, ImapError> {
        let mut parts = self.parts(&[uid], path, limit).await?;
        parts.remove(&uid).ok_or(ImapError::NotFound)
    }

    /// 对多封邮件取同一编号的部分，用于批量生成摘要。
    pub async fn parts(
        &mut self,
        uids: &[u32],
        path: &str,
        limit: Option<u32>,
    ) -> Result<BTreeMap<u32, Vec<u8>>, ImapError> {
        let path = path
            .split('.')
            .map(|n| n.parse::<NonZeroU32>())
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .and_then(|path| Vec1::try_from(path).ok())
            .ok_or(ImapError::Incomplete)?;
        self.sections(uids, Some(Section::Part(PartPath(path))), limit)
            .await
    }

    /// 取得整封邮件的原文。
    pub async fn message(&mut self, uid: u32) -> Result<Vec<u8>, ImapError> {
        let mut found = self.sections(&[uid], None, None).await?;
        found.remove(&uid).ok_or(ImapError::NotFound)
    }

    async fn sections(
        &mut self,
        uids: &[u32],
        section: Option<Section<'static>>,
        limit: Option<u32>,
    ) -> Result<BTreeMap<u32, Vec<u8>>, ImapError> {
        if uids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let items = vec![
            MessageDataItemName::Uid,
            MessageDataItemName::BodyExt {
                section,
                partial: limit.and_then(NonZeroU32::new).map(|limit| (0, limit)),
                peek: true,
            },
        ];
        let (messages, failures) = self.fetch(uid_set(uids)?, items, Vec::new()).await?;
        let mut found = BTreeMap::new();
        for items in messages.into_values() {
            let Some(uid) = uid_of(&items).filter(|uid| uids.contains(uid)) else {
                continue;
            };
            for item in items {
                if let MessageDataItem::BodyExt { data, .. } = item {
                    let bytes = data.0.map_or_else(Vec::new, |d| d.as_ref().to_vec());
                    found.insert(uid, bytes);
                }
            }
        }
        // 请求单封邮件时，响应损坏和邮件不存在是两回事。
        if failures.any && uids.len() == 1 && found.is_empty() {
            return Err(ImapError::Incomplete);
        }
        Ok(found)
    }

    async fn fetch(
        &mut self,
        set: SequenceSet,
        items: Vec<MessageDataItemName<'static>>,
        modifiers: Vec<FetchModifier>,
    ) -> Result<
        (
            BTreeMap<NonZeroU32, Vec<MessageDataItem<'static>>>,
            Failures,
        ),
        ImapError,
    > {
        let options = ImapMessageFetchOptions {
            uid: true,
            modifiers,
        };
        let output = self
            .command(async |c| c.fetch(set, items.into(), options).await)
            .await?;
        let failures = Failures {
            any: !output.skipped.is_empty() || !output.partial.is_empty(),
            partial: output.partial,
        };
        let messages = output
            .data
            .into_iter()
            .map(|(seq, items)| (seq, items.into_inner()))
            .collect();
        Ok((messages, failures))
    }
}

/// 响应中没能解析的内容。
struct Failures {
    any: bool,
    partial: Vec<ImapFetchPartial>,
}

fn uid_of(items: &[MessageDataItem<'_>]) -> Option<u32> {
    items.iter().find_map(|item| match item {
        MessageDataItem::Uid(uid) => Some(uid.get()),
        _ => None,
    })
}

fn parse_flags(flags: &[FlagFetch<'_>]) -> Flags {
    let has = |flag: ImapFlag<'static>| flags.contains(&FlagFetch::Flag(flag));
    Flags {
        seen: has(ImapFlag::Seen),
        flagged: has(ImapFlag::Flagged),
        deleted: has(ImapFlag::Deleted),
    }
}

/// 有的服务器把 1 至 9 日写成一位数，标准格式要求用空格补齐。
fn lenient_date(raw: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(raw).ok()?;
    let value = text.split('"').nth(1)?.trim().replacen('-', " ", 2);
    let header = format!("Date: {value}\r\n\r\n");
    let message = MessageParser::default().parse_headers(&header)?;
    Some(message.date()?.to_timestamp() * 1000)
}

/// 把编号压缩成区间，避免命令过长。
pub(super) fn uid_set(uids: &[u32]) -> Result<SequenceSet, ImapError> {
    let mut uids = uids.to_vec();
    uids.sort_unstable();
    uids.dedup();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for uid in uids {
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == uid => *end = uid,
            _ => ranges.push((uid, uid)),
        }
    }
    let text: Vec<String> = ranges
        .into_iter()
        .map(|(start, end)| {
            if start == end {
                start.to_string()
            } else {
                format!("{start}:{end}")
            }
        })
        .collect();
    sequence(&text.join(","))
}

fn sequence(text: &str) -> Result<SequenceSet, ImapError> {
    SequenceSet::try_from(text).map_err(|_| ImapError::Incomplete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_sets_are_compressed() {
        let expected = sequence("1:3,7,9:10").unwrap();
        assert_eq!(uid_set(&[10, 1, 2, 3, 7, 9, 3]).unwrap(), expected);
        assert!(uid_set(&[]).is_err());
        assert!(uid_set(&[0]).is_err());
    }

    #[test]
    fn single_digit_days_are_accepted() {
        let raw = br#"INTERNALDATE "1-Dec-2026 10:00:00 +0800""#;
        assert_eq!(lenient_date(raw), Some(1_796_090_400_000));
        assert_eq!(lenient_date(b"INTERNALDATE NIL"), None);
    }
}
