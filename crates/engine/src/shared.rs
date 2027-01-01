//! 各账号共用的资源。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock},
};

use ma_auth::{Platform, Provider, Providers, TokenClient};
use ma_net::Socks5Proxy;
use ma_store::{
    Account, AccountSettings, AuthKind, CredentialField, Db, StoreError, Vault, VaultError,
    credentials,
};
use rustls::ClientConfig;
use tokio::sync::{broadcast, watch};

use crate::{AccountState, EngineError, Event, TokenBroker, VaultStatus};

const EVENT_BUFFER: usize = 256;

pub(crate) struct Shared {
    pub db: Db,
    pub vault: RwLock<Result<Vault, VaultStatus>>,
    pub tls: Arc<ClientConfig>,
    pub providers: Providers,
    pub events: broadcast::Sender<Event>,
    /// 网络恢复或系统唤醒时递增，所有连接据此立即重连。
    pub network: watch::Sender<u64>,
    /// 为 `false` 时只响应用户操作，不在后台保持连接。
    pub live: watch::Sender<bool>,
    states: Mutex<HashMap<i64, AccountState>>,
    /// 每个账号只能有一个令牌管理者，重启账号任务时沿用。
    brokers: Mutex<HashMap<i64, (Option<Socks5Proxy>, TokenBroker)>>,
}

impl Shared {
    pub fn new(
        db: Db,
        vault: Result<Vault, VaultStatus>,
        tls: Arc<ClientConfig>,
        providers: Providers,
    ) -> Self {
        Self {
            db,
            vault: RwLock::new(vault),
            tls,
            providers,
            events: broadcast::channel(EVENT_BUFFER).0,
            network: watch::channel(0).0,
            live: watch::channel(false).0,
            states: Mutex::default(),
            brokers: Mutex::default(),
        }
    }

    pub fn vault(&self) -> Result<Vault, EngineError> {
        self.vault_result().map_err(|_| EngineError::Locked)
    }

    pub fn vault_result(&self) -> Result<Vault, VaultStatus> {
        self.vault
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set_vault(&self, vault: Result<Vault, VaultStatus>) {
        *self.vault.write().unwrap_or_else(PoisonError::into_inner) = vault;
    }

    pub fn emit(&self, event: Event) {
        // 没有界面时没有接收者，属于正常情况。
        let _ = self.events.send(event);
    }

    pub fn set_state(&self, account: i64, state: AccountState) {
        let previous = lock(&self.states).insert(account, state.clone());
        if previous.as_ref() != Some(&state) {
            self.emit(Event::AccountState {
                account_id: account,
                state,
            });
        }
    }

    pub fn states(&self) -> HashMap<i64, AccountState> {
        lock(&self.states).clone()
    }

    pub fn forget(&self, account: i64) {
        lock(&self.states).remove(&account);
        lock(&self.brokers).remove(&account);
    }

    /// 先确认代理接受登录，因此代理的问题在这里就会报告。
    pub async fn http(&self, proxy: Option<&Socks5Proxy>) -> Result<reqwest::Client, EngineError> {
        let proxy = match proxy {
            Some(proxy) => Some(proxy.negotiate().await.map_err(EngineError::Proxy)?),
            None => None,
        };
        ma_net::http_client(&self.tls, proxy.as_ref()).map_err(EngineError::Http)
    }

    /// 补上代理的密码。从数据库读出的设置不含密码，连接之前必须先调用。
    pub async fn unseal_proxy(
        &self,
        account: i64,
        settings: &mut AccountSettings,
    ) -> Result<(), EngineError> {
        let Some(proxy) = &mut settings.proxy else {
            return Ok(());
        };
        if proxy.username.is_none() || proxy.password.is_some() {
            return Ok(());
        }
        let vault = self.vault()?;
        let stored = self
            .db
            .read(move |conn| {
                credentials::get(conn, &vault, account, CredentialField::ProxyPassword)
            })
            .await;
        let stored = match stored {
            // 换了主密钥，原来的密码无法解密。
            Err(StoreError::Vault(VaultError::Decrypt)) => None,
            other => other?,
        };
        let credential = stored.ok_or(EngineError::ProxyPassword)?;
        proxy.password = Some(credential.value);
        Ok(())
    }

    pub fn provider(&self, id: &str) -> Result<&Provider, EngineError> {
        self.providers.by_id(id).ok_or(EngineError::UnknownProvider)
    }

    /// 账号的令牌管理者。使用密码登录的账号返回 `None`。`account` 须已补上代理密码。
    pub async fn broker(&self, account: &Account) -> Result<Option<TokenBroker>, EngineError> {
        let AuthKind::Oauth { provider } = &account.settings.auth else {
            return Ok(None);
        };
        let proxy = &account.settings.proxy;
        let current = |brokers: &HashMap<i64, (Option<Socks5Proxy>, TokenBroker)>| {
            let (used, broker) = brokers.get(&account.id)?;
            (used == proxy).then(|| broker.clone())
        };
        if let Some(broker) = current(&lock(&self.brokers)) {
            return Ok(Some(broker));
        }
        let provider = self.provider(provider)?.clone();
        let client = provider
            .client(Platform::current())
            .ok_or(EngineError::UnknownProvider)?
            .clone();
        let http = self.http(proxy.as_ref()).await?;
        let vault = self.vault()?;
        let mut brokers = lock(&self.brokers);
        // 等待期间其他连接可能已经建立。两个管理者同时刷新会使令牌作废。
        if let Some(broker) = current(&brokers) {
            return Ok(Some(broker));
        }
        let broker = TokenBroker::new(
            account.id,
            self.db.clone(),
            vault,
            TokenClient::new(http),
            provider,
            client,
        );
        brokers.insert(account.id, (proxy.clone(), broker.clone()));
        Ok(Some(broker))
    }

    /// 等待进行中的刷新结束并落盘。
    pub async fn settle_broker(&self, account: i64) -> Result<(), EngineError> {
        let broker = lock(&self.brokers).get(&account).map(|(_, b)| b.clone());
        if let Some(broker) = broker {
            broker.settle().await?;
        }
        Ok(())
    }

    /// 等待进行中的刷新结束并落盘，之后弃用该管理者。
    pub async fn retire_broker(&self, account: i64) -> Result<(), EngineError> {
        self.settle_broker(account).await?;
        lock(&self.brokers).remove(&account);
        Ok(())
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
