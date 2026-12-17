//! 每个账号一个任务，独占该账号的工作连接。
//!
//! 用户操作和后台同步都在这里依次执行，因此同一账号不会并发同步，
//! 也不会有两个操作互相覆盖。用户操作优先：同步在批次之间让出。

use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ma_mail::imap::{FolderRole, IdleOutcome, IdleStop, ImapError, ImapSession};
use ma_store::{Account, FolderInfo, folders};
use rand::Rng;
use tokio::{
    sync::{Notify, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{AccountState, EngineError, Event, Problem, connect::Connector, shared::Shared, sync};

const INBOX_INTERVAL: Duration = Duration::from_secs(3 * 60);
const FULL_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// 连接闲置超过此时间后，使用前先确认仍然有效。
const VERIFY_AFTER: Duration = Duration::from_secs(30);
const CLOSE_AFTER: Duration = Duration::from_secs(5 * 60);
/// 短于家用路由器常见的连接保留时间，避免连接被悄悄丢弃。
const IDLE_MAX: Duration = Duration::from_secs(9 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const JOB_QUEUE: usize = 32;

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type Job = Box<dyn for<'a> FnOnce(&'a mut Worker) -> BoxFuture<'a, ()> + Send>;

pub(crate) struct Handle {
    jobs: mpsc::Sender<Job>,
    task: JoinHandle<()>,
}

impl Handle {
    pub fn jobs(&self) -> Jobs {
        Jobs(self.jobs.clone())
    }

    /// 停止任务并等它结束。
    pub async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

#[derive(Clone)]
pub(crate) struct Jobs(mpsc::Sender<Job>);

impl Jobs {
    /// 在账号任务中执行一个操作并等待结果。调用者取消等待时操作仍会完成。
    pub async fn run<T, F>(&self, f: F) -> Result<T, EngineError>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut Worker) -> BoxFuture<'a, Result<T, EngineError>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |worker| {
            Box::pin(async move {
                let _ = tx.send(f(worker).await);
            })
        });
        self.0.send(job).await.map_err(|_| EngineError::Cancelled)?;
        rx.await.map_err(|_| EngineError::Cancelled)?
    }

    /// 同步并等待完成。`folder` 为空时同步全部文件夹。
    pub async fn sync(&self, folder: Option<i64>) -> Result<(), EngineError> {
        let (tx, rx) = oneshot::channel();
        self.run(move |worker| {
            Box::pin(async move {
                worker.request_sync(folder, tx);
                Ok(())
            })
        })
        .await?;
        rx.await
            .map_err(|_| EngineError::Cancelled)?
            .map_err(EngineError::Shared)
    }
}

type SyncResult = Result<(), Arc<EngineError>>;

pub(crate) struct Worker {
    pub(crate) account: Account,
    pub(crate) shared: Arc<Shared>,
    connector: Connector,
    jobs: mpsc::Receiver<Job>,
    session: Option<ImapSession>,
    last_used: Instant,
    /// 等待同步的文件夹。
    queue: VecDeque<i64>,
    /// 需要重新获取文件夹列表，之后把全部文件夹加入队列。
    full_due: bool,
    waiters: Vec<(Option<i64>, oneshot::Sender<SyncResult>)>,
    next_full: Instant,
    next_inbox: Instant,
    failures: u32,
    rejections: u32,
    retry_at: Option<Instant>,
    /// 登录失效，等待用户处理。
    blocked: bool,
    /// 尚未恢复的故障，空闲时继续显示。
    problem: Option<AccountState>,
    watcher: Option<Watcher>,
    inbox_changed: Arc<Notify>,
}

impl Worker {
    pub fn spawn(shared: Arc<Shared>, account: Account) -> Handle {
        let (tx, jobs) = mpsc::channel(JOB_QUEUE);
        let now = Instant::now();
        let worker = Self {
            connector: Connector::new(shared.clone(), account.clone()),
            account,
            shared,
            jobs,
            session: None,
            last_used: now,
            queue: VecDeque::new(),
            full_due: false,
            waiters: Vec::new(),
            next_full: now,
            next_inbox: now,
            failures: 0,
            rejections: 0,
            retry_at: None,
            blocked: false,
            problem: None,
            watcher: None,
            inbox_changed: Arc::default(),
        };
        Handle {
            jobs: tx,
            task: tokio::spawn(worker.run()),
        }
    }

    async fn run(mut self) {
        let mut network = self.shared.network.subscribe();
        let mut live = self.shared.live.subscribe();
        loop {
            self.schedule();
            if self.has_work() && self.jobs.is_empty() {
                if let Err(err) = self.step().await {
                    self.fail(err);
                }
                continue;
            }
            self.report_idle();
            let wake = self.next_wake();
            let inbox_changed = self.inbox_changed.clone();
            tokio::select! {
                biased;
                job = self.jobs.recv() => match job {
                    Some(job) => job(&mut self).await,
                    None => break,
                },
                _ = live.changed() => self.next_full = Instant::now(),
                _ = network.changed() => self.reconnect(),
                () = inbox_changed.notified() => self.enqueue_inbox().await,
                () = sleep_until(wake) => {}
            }
        }
    }

    /// 是否应当在后台自动同步。
    fn active(&self) -> bool {
        self.account.settings.enabled && *self.shared.live.borrow() && !self.blocked
    }

    fn has_work(&self) -> bool {
        (self.full_due || !self.queue.is_empty())
            && self.retry_at.is_none_or(|at| at <= Instant::now())
    }

    /// 把到期的定时同步加入队列，并关闭不再需要的连接。
    fn schedule(&mut self) {
        let now = Instant::now();
        if self.active() {
            if now >= self.next_full {
                self.full_due = true;
                self.next_full = now + FULL_INTERVAL;
                self.next_inbox = now + INBOX_INTERVAL;
            } else if now >= self.next_inbox {
                self.next_inbox = now + INBOX_INTERVAL;
                if !self.is_watching() {
                    self.inbox_changed.notify_one();
                }
            }
        } else {
            self.watcher = None;
        }
        if now >= self.last_used + CLOSE_AFTER {
            self.session = None;
        }
    }

    fn next_wake(&self) -> Instant {
        let mut wake = Instant::now() + FULL_INTERVAL;
        if self.active() {
            wake = wake.min(self.next_full).min(self.next_inbox);
        }
        if self.full_due || !self.queue.is_empty() {
            wake = wake.min(self.retry_at.unwrap_or(wake));
        }
        if self.session.is_some() {
            wake = wake.min(self.last_used + CLOSE_AFTER);
        }
        wake
    }

    fn report_idle(&self) {
        let state = if let Some(problem) = &self.problem {
            problem.clone()
        } else if !self.account.settings.enabled {
            AccountState::Disabled
        } else if !self.active() {
            AccountState::Idle
        } else if self.is_watching() {
            AccountState::Watching
        } else {
            AccountState::Polling
        };
        self.set_state(state);
    }

    fn set_state(&self, state: AccountState) {
        self.shared.set_state(self.account.id, state);
    }

    fn is_watching(&self) -> bool {
        self.watcher.as_ref().is_some_and(|w| *w.active.borrow())
    }

    /// 网络恢复后旧连接大多已经失效，立即重新开始。
    fn reconnect(&mut self) {
        self.session = None;
        self.watcher = None;
        self.retry_at = None;
        self.failures = 0;
        if !self.blocked {
            self.problem = None;
        }
        self.next_full = Instant::now();
    }

    fn request_sync(&mut self, folder: Option<i64>, done: oneshot::Sender<SyncResult>) {
        self.retry_at = None;
        self.blocked = false;
        match folder {
            Some(id) => self.enqueue_first(id),
            None => {
                self.full_due = true;
                self.next_full = Instant::now() + FULL_INTERVAL;
            }
        }
        self.waiters.push((folder, done));
    }

    pub(crate) fn enqueue_first(&mut self, folder: i64) {
        self.queue.retain(|id| *id != folder);
        self.queue.push_front(folder);
    }

    async fn enqueue_inbox(&mut self) {
        let id = self.account.id;
        let inbox = self
            .shared
            .db
            .read(move |conn| folders::by_role(conn, id, FolderRole::Inbox))
            .await;
        match inbox {
            Ok(Some(inbox)) => self.enqueue_first(inbox.id),
            Ok(None) => self.full_due = true,
            Err(err) => self.fail(err.into()),
        }
    }

    /// 执行一步后台同步：取文件夹列表，或同步一个文件夹。
    async fn step(&mut self) -> Result<(), EngineError> {
        self.session().await?;
        self.set_state(AccountState::Syncing);
        if self.full_due {
            self.refresh_folders().await?;
            self.full_due = false;
        }
        if let Some(id) = self.queue.front().copied() {
            let complete = self.sync_one(id).await?;
            if complete {
                self.queue.retain(|queued| *queued != id);
                self.finish(Some(id), &Ok(()));
            }
        }
        if self.queue.is_empty() {
            self.finish(None, &Ok(()));
        }
        self.failures = 0;
        self.start_watching().await;
        Ok(())
    }

    async fn refresh_folders(&mut self) -> Result<(), EngineError> {
        let list = self.session().await?.folders().await?;
        if !list.complete {
            tracing::warn!(account = self.account.id, "文件夹列表不完整");
        }
        let id = self.account.id;
        let (changed, stored) = self
            .shared
            .db
            .write(move |txn| {
                let changed = folders::replace(txn, id, &list.folders, list.complete)?;
                Ok((changed, folders::list(txn, id)?))
            })
            .await?;
        if changed {
            self.shared.emit(Event::FoldersChanged { account_id: id });
        }
        // “全部邮件”这类文件夹与其他文件夹重复，只在用户打开时同步。
        let wanted = stored.iter().filter(|f| {
            f.selectable && !matches!(f.role, Some(FolderRole::All | FolderRole::Flagged))
        });
        for folder in wanted {
            if !self.queue.contains(&folder.id) {
                self.queue.push_back(folder.id);
            }
        }
        Ok(())
    }

    /// 返回 `false` 表示提前让出，需要继续。
    async fn sync_one(&mut self, id: i64) -> Result<bool, EngineError> {
        let folder = match self.folder(id).await {
            Ok(folder) if folder.selectable => folder,
            // 文件夹已被删除。
            Ok(_) | Err(EngineError::Store(ma_store::StoreError::NotFound)) => return Ok(true),
            Err(err) => return Err(err),
        };
        self.session().await?;
        let Some(session) = self.session.as_mut() else {
            return Ok(false);
        };
        let (jobs, shared, account_id) = (&self.jobs, &self.shared, self.account.id);
        let mut report = sync::Report::default();
        let result = sync::sync_folder(session, &shared.db, &folder, &mut report, || {
            shared.emit(Event::MessagesChanged {
                account_id,
                folder_id: id,
            });
            !jobs.is_empty()
        })
        .await;
        self.last_used = Instant::now();
        if report.changed {
            self.messages_changed(id);
        }
        if folder.role == Some(FolderRole::Inbox) && !report.arrived.is_empty() {
            self.shared.emit(Event::NewMail {
                account_id,
                messages: report.arrived,
            });
        }
        match result {
            // 个别文件夹没有权限或已被删除，不影响其他文件夹。
            Err(EngineError::Imap(ImapError::Rejected(_)))
                if folder.role != Some(FolderRole::Inbox) =>
            {
                tracing::warn!(
                    account = self.account.id,
                    folder = id,
                    "服务器拒绝打开文件夹"
                );
                Ok(true)
            }
            other => other,
        }
    }

    pub(crate) fn messages_changed(&self, folder_id: i64) {
        self.shared.emit(Event::MessagesChanged {
            account_id: self.account.id,
            folder_id,
        });
    }

    pub(crate) async fn folder(&self, id: i64) -> Result<FolderInfo, EngineError> {
        Ok(self
            .shared
            .db
            .read(move |conn| folders::get(conn, id))
            .await?)
    }

    /// 取得可用的工作连接，必要时重新连接。
    pub(crate) async fn session(&mut self) -> Result<&mut ImapSession, EngineError> {
        let mut usable = self.session.as_ref().is_some_and(|s| s.is_usable());
        if usable
            && self.last_used.elapsed() > VERIFY_AFTER
            && let Some(session) = self.session.as_mut()
        {
            let check = timeout(Duration::from_secs(10), session.noop()).await;
            usable = matches!(check, Ok(Ok(())));
        }
        if !usable {
            self.session = None;
            self.set_state(AccountState::Connecting);
            self.session = Some(self.connector.imap().await?);
            // 能够登录就说明之前的故障已经消除。
            self.problem = None;
            self.retry_at = None;
            self.blocked = false;
            self.rejections = 0;
        }
        self.last_used = Instant::now();
        self.session.as_mut().ok_or(EngineError::Interrupted)
    }

    fn fail(&mut self, err: EngineError) {
        tracing::warn!(account = self.account.id, error = %err.log_text(), "同步失败");
        self.session = None;
        self.failures += 1;
        let rejected = matches!(err, EngineError::Imap(ImapError::AuthRejected(_)));
        if rejected {
            self.rejections += 1;
        }
        // 服务器偶尔会误报密码错误，连续两次才认定。
        self.blocked = err.requires_login() || self.rejections >= 2;
        let mut problem = Problem {
            code: err.code(),
            message: err.describe(),
            retry_at: None,
        };
        if self.blocked {
            self.watcher = None;
            self.problem = Some(AccountState::NeedsLogin(problem));
        } else {
            let delay = match &err {
                // 重试没有立竿见影的作用，放慢频率。
                EngineError::Imap(
                    ImapError::MailboxUnavailable(_) | ImapError::NoAuthMechanism,
                )
                | EngineError::Locked => MAX_BACKOFF,
                _ => backoff(self.failures),
            };
            self.retry_at = Some(Instant::now() + delay);
            if self.active() {
                problem.retry_at = Some(now_millis() + delay.as_millis() as i64);
            }
            self.problem = Some(AccountState::Waiting(problem));
        }
        self.report_idle();
        if !self.active() {
            self.queue.clear();
            self.full_due = false;
        }
        let err = Err(Arc::new(err));
        for (_, waiter) in self.waiters.drain(..) {
            let _ = waiter.send(err.clone());
        }
    }

    /// 通知等待该文件夹（或全部）同步完成的调用者。
    fn finish(&mut self, target: Option<i64>, result: &SyncResult) {
        let (done, rest) = self
            .waiters
            .drain(..)
            .partition(|(wanted, _)| *wanted == target);
        self.waiters = rest;
        for (_, waiter) in done {
            let _ = waiter.send(result.clone());
        }
    }

    async fn start_watching(&mut self) {
        let supported = self.session.as_ref().is_some_and(|s| s.supports_idle());
        let wanted = self.active() && self.account.settings.use_idle && supported;
        if !wanted || self.watcher.is_some() {
            return;
        }
        let id = self.account.id;
        let inbox = self
            .shared
            .db
            .read(move |conn| folders::by_role(conn, id, FolderRole::Inbox))
            .await;
        if let Ok(Some(inbox)) = inbox {
            self.watcher = Some(Watcher::spawn(
                self.connector.clone(),
                inbox.path,
                self.inbox_changed.clone(),
            ));
        }
    }
}

/// 用单独的连接等待收件箱变化。出错时只影响推送，工作任务会改为定时检查。
struct Watcher {
    task: JoinHandle<()>,
    active: watch::Receiver<bool>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Watcher {
    fn spawn(connector: Connector, inbox: String, changed: Arc<Notify>) -> Self {
        let (tx, active) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut failures = 0;
            loop {
                let started = Instant::now();
                let result = watch_inbox(&connector, &inbox, &changed, &tx).await;
                tx.send_replace(false);
                // 唤醒工作任务，让它改为定时检查并更新状态。
                changed.notify_one();
                if let Err(err) = result {
                    tracing::info!(error = %err.log_text(), "收件箱推送中断");
                }
                // 正常工作过一段时间后断开，不算连续失败。
                failures = if started.elapsed() > MAX_BACKOFF {
                    1
                } else {
                    failures + 1
                };
                sleep(backoff(failures)).await;
            }
        });
        Self { task, active }
    }
}

async fn watch_inbox(
    connector: &Connector,
    inbox: &str,
    changed: &Notify,
    active: &watch::Sender<bool>,
) -> Result<(), EngineError> {
    let mut session = connector.imap().await?;
    session.select(inbox).await?;
    active.send_replace(true);
    // 连接建立之前到达的邮件不会有推送。
    changed.notify_one();
    let stop = IdleStop::default();
    loop {
        if session.idle(IDLE_MAX, &stop).await? == IdleOutcome::Changed {
            changed.notify_one();
        }
    }
}

/// 指数退避，加入随机量避免大量账号同时重连。
fn backoff(failures: u32) -> Duration {
    let base = Duration::from_secs(5) * 2u32.pow(failures.clamp(1, 7) - 1);
    base.min(MAX_BACKOFF)
        .mul_f64(rand::rng().random_range(0.8..1.0))
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_bounded() {
        assert!(backoff(1) <= Duration::from_secs(5));
        assert!(backoff(3) > backoff(1));
        for failures in [0, 7, 8, 1000, u32::MAX] {
            assert!(backoff(failures) <= MAX_BACKOFF);
        }
    }
}
