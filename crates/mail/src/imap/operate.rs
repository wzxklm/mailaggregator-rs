use io_imap::{
    client::ImapClientAsync,
    rfc3501::{
        append::ImapMessageAppendOptions, copy::ImapMessageCopyOptions,
        store::ImapMessageStoreOptions,
    },
    rfc6851::r#move::ImapMessageMoveOptions,
    types::{
        flag::{Flag as ImapFlag, StoreType},
        mailbox::Mailbox,
        response::Capability,
        search::SearchKey,
    },
};

use super::{ImapError, ImapSession, fetch::uid_set};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Flag {
    Seen,
    Flagged,
}

/// 从文件夹中移除邮件的结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removal {
    /// 已经从服务器上清除。
    Expunged,
    /// 只加上了删除标记。服务器不支持单独清除，而文件夹里还有其他
    /// 已标记删除的邮件，直接清除会连带删掉它们。
    MarkedOnly,
}

impl ImapSession {
    /// 给当前文件夹中的邮件加上或去掉标志。
    pub async fn set_flag(&mut self, uids: &[u32], flag: Flag, on: bool) -> Result<(), ImapError> {
        let flag = match flag {
            Flag::Seen => ImapFlag::Seen,
            Flag::Flagged => ImapFlag::Flagged,
        };
        let kind = if on {
            StoreType::Add
        } else {
            StoreType::Remove
        };
        self.store(uids, kind, flag).await
    }

    /// 移动到另一个文件夹。复制失败时不会触碰原邮件。
    pub async fn move_to(&mut self, uids: &[u32], target: &str) -> Result<Removal, ImapError> {
        let set = uid_set(uids)?;
        let mailbox =
            Mailbox::try_from(target.to_owned()).map_err(|_| ImapError::InvalidMailbox)?;
        if self.has_capability(&Capability::Move) {
            let options = ImapMessageMoveOptions { uid: true };
            self.command(async |c| c.r#move(set, mailbox, options).await)
                .await?;
            return Ok(Removal::Expunged);
        }
        let options = ImapMessageCopyOptions { uid: true };
        self.command(async |c| c.copy(set, mailbox, options).await)
            .await?;
        self.delete_permanently(uids).await
    }

    /// 永久删除指定邮件，绝不影响其他已标记删除的邮件。
    pub async fn delete_permanently(&mut self, uids: &[u32]) -> Result<Removal, ImapError> {
        self.store(uids, StoreType::Add, ImapFlag::Deleted).await?;
        if self.has_capability(&Capability::UidPlus) {
            let set = uid_set(uids)?;
            self.command(async |c| c.uid_expunge(set).await).await?;
            return Ok(Removal::Expunged);
        }
        let marked = self.search(vec![SearchKey::Deleted]).await?;
        if marked.iter().any(|uid| !uids.contains(uid)) {
            return Ok(Removal::MarkedOnly);
        }
        self.command(async |c| c.expunge().await).await?;
        Ok(Removal::Expunged)
    }

    /// 把邮件存入文件夹并标为已读。
    pub async fn append(&mut self, folder: &str, message: &[u8]) -> Result<(), ImapError> {
        let mailbox =
            Mailbox::try_from(folder.to_owned()).map_err(|_| ImapError::InvalidMailbox)?;
        let options = ImapMessageAppendOptions {
            flags: vec![ImapFlag::Seen],
            ..Default::default()
        };
        self.command(async |c| c.append(mailbox, message, options).await)
            .await
            .map(drop)
    }

    async fn store(
        &mut self,
        uids: &[u32],
        kind: StoreType,
        flag: ImapFlag<'static>,
    ) -> Result<(), ImapError> {
        let set = uid_set(uids)?;
        let options = ImapMessageStoreOptions { uid: true };
        self.command(async |c| c.store(set, kind, vec![flag], options).await)
            .await
            .map(drop)
    }
}
