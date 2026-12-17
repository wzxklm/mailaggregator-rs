//! 用户对邮件的操作，都在账号任务中执行。

use ma_mail::{
    Part,
    html::escape,
    imap::{Flag, FolderRole, ImapError, ImapSession, Removal},
    mime,
};
use ma_store::{AttachmentInfo, Body, BodyParts, MessageDetail, folders, messages};

use crate::{EngineError, sync, worker::Worker};

/// 单个正文部分的大小上限。更大的内容无法正常显示。
const MAX_BODY: u32 = 8 * 1024 * 1024;

impl Worker {
    /// 打开文件夹，并确认本地编号仍然有效。
    async fn open_folder(&mut self, id: i64) -> Result<&mut ImapSession, EngineError> {
        let folder = self.folder(id).await?;
        let known = self
            .shared
            .db
            .read(move |conn| folders::cursor(conn, id))
            .await?;
        let selected = self.session().await?.select(&folder.path).await?;
        if selected.uid_validity.is_none() || selected.uid_validity != known.uid_validity {
            self.enqueue_first(id);
            return Err(EngineError::Stale);
        }
        self.session().await
    }

    async fn detail(&self, id: i64) -> Result<MessageDetail, EngineError> {
        Ok(self
            .shared
            .db
            .read(move |conn| messages::detail(conn, id))
            .await?)
    }

    /// 取得正文，本地没有时从服务器下载并保存。
    pub(crate) async fn load_body(&mut self, id: i64) -> Result<MessageDetail, EngineError> {
        let detail = self.detail(id).await?;
        if detail.body.is_some() {
            return Ok(detail);
        }
        let (folder, uid) = (detail.info.folder_id, detail.uid);
        let result = async {
            let session = self.open_folder(folder).await?;
            Ok(match &detail.body_parts {
                Some(parts) => (download_body(session, uid, parts).await?, None),
                None => {
                    let parsed = mime::parse_message(&session.message(uid).await?);
                    let attachments: Vec<_> = parsed
                        .attachments
                        .iter()
                        .map(|part| {
                            let path = format!("{RAW}{}", part.path);
                            sync::new_attachment(part, path, part.size.into())
                        })
                        .collect();
                    let body = Body {
                        text: parsed.text,
                        html: parsed.html,
                    };
                    (body, Some(attachments))
                }
            })
        }
        .await;
        let (body, attachments) = self.resync_if_gone(folder, result)?;
        let preview = match (&body.text, &body.html) {
            (Some(text), _) if !text.trim().is_empty() => mime::preview(text, false),
            (_, Some(html)) => mime::preview(html, true),
            _ => String::new(),
        };
        self.shared
            .db
            .write(move |txn| messages::set_body(txn, id, &body, &preview, attachments.as_deref()))
            .await?;
        self.detail(id).await
    }

    /// 下载附件并还原为原始内容。
    pub(crate) async fn download(
        &mut self,
        attachment: AttachmentInfo,
    ) -> Result<Vec<u8>, EngineError> {
        let detail = self.detail(attachment.message_id).await?;
        let (folder, uid) = (detail.info.folder_id, detail.uid);
        let result = async {
            let session = self.open_folder(folder).await?;
            if let Some(index) = attachment.part.strip_prefix(RAW) {
                let raw = session.message(uid).await?;
                return index
                    .parse()
                    .ok()
                    .and_then(|index| mime::raw_attachment(&raw, index))
                    .ok_or(EngineError::Imap(ImapError::NotFound));
            }
            let raw = session.part(uid, &attachment.part, None).await?;
            let part = Part {
                encoding: attachment.encoding,
                ..Default::default()
            };
            Ok(mime::decode_bytes(&part, &raw))
        }
        .await;
        self.resync_if_gone(folder, result)
    }

    /// 邮件已被其他设备删除时，让本地列表尽快更新。
    fn resync_if_gone<T>(
        &mut self,
        folder: i64,
        result: Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        if matches!(result, Err(EngineError::Imap(ImapError::NotFound))) {
            self.enqueue_first(folder);
        }
        result
    }

    pub(crate) async fn set_flag(
        &mut self,
        ids: Vec<i64>,
        flag: Flag,
        on: bool,
    ) -> Result<(), EngineError> {
        for (folder, items) in self.locate(ids).await? {
            let uids: Vec<u32> = items.iter().map(|(_, uid)| *uid).collect();
            let session = self.open_folder(folder).await?;
            session.set_flag(&uids, flag, on).await?;
            self.shared
                .db
                .write(move |txn| {
                    items.iter().try_for_each(|(id, _)| match flag {
                        Flag::Seen => messages::mark(txn, *id, Some(on), None),
                        Flag::Flagged => messages::mark(txn, *id, None, Some(on)),
                    })
                })
                .await?;
            self.messages_changed(folder);
        }
        Ok(())
    }

    pub(crate) async fn move_to(&mut self, ids: Vec<i64>, target: i64) -> Result<(), EngineError> {
        let target = self.folder(target).await?;
        if target.account_id != self.account.id {
            return Err(EngineError::CrossAccount);
        }
        for (folder, items) in self.locate(ids).await? {
            if folder == target.id {
                continue;
            }
            let uids: Vec<u32> = items.iter().map(|(_, uid)| *uid).collect();
            let session = self.open_folder(folder).await?;
            let removal = session.move_to(&uids, &target.path).await?;
            self.removed(folder, uids, removal).await?;
        }
        self.enqueue_first(target.id);
        Ok(())
    }

    /// 移入“已删除”；已经在其中的邮件，或 `permanent` 为真时，永久删除。
    pub(crate) async fn delete(
        &mut self,
        ids: Vec<i64>,
        permanent: bool,
    ) -> Result<(), EngineError> {
        let account = self.account.id;
        let trash = self
            .shared
            .db
            .read(move |conn| folders::by_role(conn, account, FolderRole::Trash))
            .await?;
        let mut to_trash = Vec::new();
        for (folder, items) in self.locate(ids).await? {
            if permanent || trash.as_ref().is_some_and(|trash| trash.id == folder) {
                let uids: Vec<u32> = items.iter().map(|(_, uid)| *uid).collect();
                let session = self.open_folder(folder).await?;
                let removal = session.delete_permanently(&uids).await?;
                self.removed(folder, uids, removal).await?;
            } else {
                to_trash.extend(items.into_iter().map(|(id, _)| id));
            }
        }
        if to_trash.is_empty() {
            return Ok(());
        }
        let trash = trash.ok_or(EngineError::NoTrash)?;
        self.move_to(to_trash, trash.id).await
    }

    async fn removed(
        &mut self,
        folder: i64,
        uids: Vec<u32>,
        removal: Removal,
    ) -> Result<(), EngineError> {
        self.shared
            .db
            .write(move |txn| match removal {
                Removal::Expunged => messages::remove(txn, folder, &uids),
                Removal::MarkedOnly => messages::mark_deleted(txn, folder, &uids),
            })
            .await?;
        self.messages_changed(folder);
        Ok(())
    }

    pub(crate) async fn load_older(&mut self, folder: i64) -> Result<(), EngineError> {
        let info = self.folder(folder).await?;
        let db = self.shared.db.clone();
        let added = sync::load_older(self.session().await?, &db, &info).await?;
        if added {
            self.messages_changed(folder);
        }
        self.shared.emit(crate::Event::FoldersChanged {
            account_id: self.account.id,
        });
        Ok(())
    }

    /// 把发出的邮件存入“已发送”。服务器已经自动保存时不再重复。
    /// 返回 `false` 表示没有合适的文件夹。
    pub(crate) async fn save_sent(
        &mut self,
        message_id: String,
        copy: Vec<u8>,
    ) -> Result<bool, EngineError> {
        let account = self.account.id;
        let sent = self
            .shared
            .db
            .read(move |conn| folders::by_role(conn, account, FolderRole::Sent))
            .await?;
        let Some(sent) = sent else {
            return Ok(false);
        };
        let session = self.session().await?;
        session.select(&sent.path).await?;
        if session.uids_by_message_id(&message_id).await?.is_empty() {
            session.append(&sent.path, &copy).await?;
        }
        self.enqueue_first(sent.id);
        Ok(true)
    }

    async fn locate(&self, ids: Vec<i64>) -> Result<messages::Located, EngineError> {
        Ok(self
            .shared
            .db
            .read(move |conn| messages::locate(conn, &ids))
            .await?)
    }
}

/// 附件来自整封原文而不是单独的部分。
const RAW: &str = "raw:";

async fn download_body(
    session: &mut ImapSession,
    uid: u32,
    parts: &BodyParts,
) -> Result<Body, EngineError> {
    let mut loaded: Vec<(&str, String)> = Vec::new();
    for part in parts.text.iter().chain(&parts.html) {
        if loaded.iter().all(|(path, _)| *path != part.path) {
            let raw = session.part(uid, &part.path, Some(MAX_BODY)).await?;
            loaded.push((&part.path, mime::decode_text(part, &raw)));
        }
    }
    let find = |part: &Part| {
        loaded
            .iter()
            .find(|(path, _)| *path == part.path)
            .map_or("", |(_, text)| text.as_str())
    };
    let text: Vec<&str> = parts
        .text
        .iter()
        .filter(|part| !part.is_html())
        .map(find)
        .collect();
    let html: Vec<String> = parts
        .html
        .iter()
        .map(|part| match part.is_html() {
            true => find(part).to_owned(),
            false => format!(
                "<div style=\"white-space:pre-wrap\">{}</div>",
                escape(find(part))
            ),
        })
        .collect();
    Ok(Body {
        text: (!text.is_empty()).then(|| text.join("\n")),
        html: parts
            .html
            .iter()
            .any(Part::is_html)
            .then(|| html.join("\n")),
    })
}
