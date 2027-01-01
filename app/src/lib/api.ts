import { invoke } from '@tauri-apps/api/core'

export type VaultStatus =
  | 'unlocked'
  | 'locked'
  | 'unavailable'
  | 'passphrase_required'
  | 'key_lost'

export interface Preferences {
  language: 'zh' | 'en' | null
  closeToTray: boolean
  notifications: boolean
  realtime: boolean
  remoteImages: boolean
  verboseLog: boolean
  checkUpdates: boolean
  /** 用户选择跳过的版本。 */
  skippedVersion: string | null
}

export interface Status {
  vault: VaultStatus
  selfTest: boolean
  preferences: Preferences
  version: string
  mobile: boolean
}

export type Security = 'tls' | 'starttls' | 'plain'

export interface Endpoint {
  host: string
  port: number
  security: Security
}

export interface Proxy {
  host: string
  port: number
  /** 为空表示代理不需要登录。 */
  username: string | null
  /** 只用于提交。读取账号时没有此项，提交时省略表示保留已保存的密码。 */
  password?: string
}

export type Auth = { kind: 'password' } | { kind: 'oauth'; provider: string }

export interface AccountSettings {
  displayName: string | null
  user: string
  imap: Endpoint
  smtp: Endpoint
  auth: Auth
  proxy: Proxy | null
  enabled: boolean
  useIdle: boolean
}

export interface Account extends AccountSettings {
  id: number
  email: string
}

export interface OauthOption {
  id: string
  name: string
}

export interface Discovery {
  imap: Endpoint
  smtp: Endpoint | null
  user: string
  needsConfirmation: boolean
  oauth: OauthOption | null
  password: boolean
}

export interface Problem {
  code: string
  message: string
  retryAt: number | null
}

export type AccountState =
  | { kind: 'disabled' | 'idle' | 'connecting' | 'syncing' | 'watching' | 'polling' }
  | ({ kind: 'waiting' | 'needsLogin' } & Problem)

export type FolderRole =
  | 'inbox'
  | 'sent'
  | 'drafts'
  | 'trash'
  | 'junk'
  | 'archive'
  | 'all'
  | 'flagged'

export interface Folder {
  id: number
  accountId: number
  path: string
  name: string
  role: FolderRole | null
  selectable: boolean
  unread: number
  hasMore: boolean
}

export interface Contact {
  name?: string
  address: string
}

export interface Message {
  id: number
  accountId: number
  folderId: number
  from: Contact
  to: Contact[]
  subject: string
  date: number
  preview: string
  isRead: boolean
  isFlagged: boolean
  hasAttachments: boolean
}

export interface Attachment {
  id: number
  fileName: string
  contentType: string
  size: number
  inline: boolean
}

export interface MessageDetail extends Message {
  cc: Contact[]
  replyTo: Contact[]
  attachments: Attachment[]
}

export interface OpenedMessage {
  detail: MessageDetail
  url: string
  blockedImages: boolean
}

export type Scope = { kind: 'unified' } | { kind: 'account' | 'folder'; id: number }

export interface MessageQuery {
  scope: Scope
  unreadOnly: boolean
  flaggedOnly: boolean
  before: [date: number, id: number] | null
  limit: number
}

export type ReplyKind = 'reply' | 'replyAll' | 'forward'

export interface Quote {
  messageId: number
  kind: ReplyKind
}

export interface Prefilled {
  accountId: number
  to: string
  cc: string
  subject: string
  quote: Quote
  attachments: Attachment[]
}

export interface Draft {
  accountId: number
  to: string
  cc: string
  bcc: string
  subject: string
  text: string
  quote: Quote | null
  language: 'zh' | 'en'
  forwarded: number[]
}

export interface ExportOptions {
  accounts: boolean
  totp: boolean
}

export interface ImportReport {
  accountsAdded: number
  /** 本机已有，没有导入。 */
  accountsExisting: string[]
  /** 本机不支持该登录方式，没有导入。 */
  accountsUnsupported: string[]
  /** 与原设备共用令牌（Outlook、Fastmail），建议重新登录。 */
  reloginAdvised: string[]
  /** 令牌在本机无法使用，必须重新登录。 */
  reloginRequired: string[]
  totpAdded: number
  totpExisting: number
}

/** 与 Rust 端 `MIN_EXPORT_PASSWORD` 一致。 */
export const MIN_EXPORT_PASSWORD = 8

export interface PickedFile {
  id: string
  name: string
  size: number
}

export interface AiSettings {
  baseUrl: string
  model: string
  language: string
  translatePrompt: string
  summarizePrompt: string
}

export type AiTask = 'translate' | 'summarize'

export interface TotpConfig {
  issuer: string
  label: string
  algorithm: 'SHA1' | 'SHA256' | 'SHA512'
  digits: number
  period: number
}

export interface TotpCode extends TotpConfig {
  id: number
  code: string | null
  expiresAt: number
}

export type EngineEvent =
  | { kind: 'accountsChanged' }
  | { kind: 'accountState'; accountId: number; state: AccountState }
  | { kind: 'foldersChanged'; accountId: number }
  | { kind: 'messagesChanged'; accountId: number; folderId: number }
  | { kind: 'newMail'; accountId: number; messages: Message[] }

export interface UpdateInfo {
  version: string
  /** 能否在应用内安装，否则只能打开发布页。 */
  installable: boolean
  /** 重启后需要用户重新输入的东西：钥匙串授权，或全部登录信息。 */
  notice: 'keychain' | 'session' | null
}

export interface UpdateProgress {
  received: number
  total: number | null
}

export interface SelfTestPage {
  url: string
  linkUrl: string
}

export const api = {
  status: () => invoke<Status>('status'),
  selfTestPage: () => invoke<SelfTestPage>('self_test_page'),
  selfTestFinish: (error: string | null) => invoke<void>('self_test_finish', { error }),

  unlock: () => invoke<VaultStatus>('unlock'),
  unlockWithPassphrase: (passphrase: string) =>
    invoke<void>('unlock_with_passphrase', { passphrase }),
  createPassphrase: (passphrase: string) => invoke<void>('create_passphrase', { passphrase }),
  useSessionOnly: () => invoke<void>('use_session_only'),
  resetVault: () => invoke<VaultStatus>('reset_vault'),

  accounts: () => invoke<Account[]>('accounts'),
  accountStates: () => invoke<Record<number, AccountState>>('account_states'),
  discover: (email: string, proxy: Proxy | null) =>
    invoke<Discovery | null>('discover', { email, proxy }),
  oauthOption: (host: string) => invoke<OauthOption | null>('oauth_option', { host }),
  addWithPassword: (email: string, settings: AccountSettings, password: string) =>
    invoke<Account>('add_with_password', { email, settings, password }),
  addWithOauth: (email: string, settings: AccountSettings) =>
    invoke<Account>('add_with_oauth', { email, settings }),
  reauthorize: (id: number) => invoke<void>('reauthorize', { id }),
  cancelAuthorization: () => invoke<void>('cancel_authorization'),
  changePassword: (id: number, password: string) =>
    invoke<void>('change_password', { id, password }),
  updateAccount: (id: number, settings: AccountSettings) =>
    invoke<void>('update_account', { id, settings }),
  setAccountEnabled: (id: number, enabled: boolean) =>
    invoke<void>('set_account_enabled', { id, enabled }),
  deleteAccount: (id: number) => invoke<void>('delete_account', { id }),
  checkSmtp: (id: number) => invoke<void>('check_smtp', { id }),

  folders: (account: number) => invoke<Folder[]>('folders', { account }),
  messages: (query: MessageQuery) => invoke<Message[]>('messages', { query }),
  syncAccount: (id: number) => invoke<void>('sync_account', { id }),
  syncFolder: (id: number) => invoke<void>('sync_folder', { id }),
  loadOlder: (folder: number) => invoke<void>('load_older', { folder }),
  networkChanged: () => invoke<void>('network_changed'),
  openMessage: (id: number, remoteImages: boolean) =>
    invoke<OpenedMessage>('open_message', { id, remoteImages }),
  setRead: (ids: number[], read: boolean) => invoke<void>('set_read', { ids, read }),
  setFlagged: (ids: number[], flagged: boolean) =>
    invoke<void>('set_flagged', { ids, flagged }),
  moveMessages: (ids: number[], folder: number) =>
    invoke<void>('move_messages', { ids, folder }),
  deleteMessages: (ids: number[], permanent: boolean) =>
    invoke<void>('delete_messages', { ids, permanent }),
  saveAttachment: (id: number) => invoke<boolean>('save_attachment', { id }),

  pickFiles: () => invoke<PickedFile[]>('pick_files'),
  dropFile: (id: string) => invoke<void>('drop_file', { id }),
  prepareReply: (id: number, kind: ReplyKind) =>
    invoke<Prefilled>('prepare_reply', { id, kind }),
  send: (draft: Draft, files: string[]) =>
    invoke<'saved' | 'missing'>('send', { draft, files }),

  /** 用户取消保存时返回 false。 */
  exportData: (password: string, options: ExportOptions) =>
    invoke<boolean>('export_data', { password, options }),
  pickImport: () => invoke<PickedFile | null>('pick_import'),
  importData: (file: string, password: string) =>
    invoke<ImportReport>('import_data', { file, password }),

  aiSettings: () => invoke<AiSettings & { hasKey: boolean }>('ai_settings'),
  /** `key` 为 null 时保留原有密钥，为空字符串时清除。 */
  saveAiSettings: (settings: AiSettings, key: string | null) =>
    invoke<void>('save_ai_settings', { settings, key }),
  askAi: (id: number, task: AiTask) =>
    invoke<{ url: string; truncated: boolean }>('ask_ai', { id, task, language: null }),

  totpCodes: () => invoke<TotpCode[]>('totp_codes'),
  addTotp: (config: TotpConfig, secret: string) =>
    invoke<number>('add_totp', { config, secret }),
  importTotp: (uri: string) => invoke<number>('import_totp', { uri }),
  updateTotp: (id: number, config: TotpConfig, secret: string | null) =>
    invoke<void>('update_totp', { id, config, secret }),
  deleteTotp: (id: number) => invoke<void>('delete_totp', { id }),
  copySecret: (text: string) => invoke<void>('copy_secret', { text }),

  savePreferences: (preferences: Preferences) =>
    invoke<void>('save_preferences', { preferences }),
  setLocale: (locale: 'zh' | 'en') => invoke<void>('set_locale', { locale }),
  openLogFolder: () => invoke<void>('open_log_folder'),
  takeOpenRequest: () => invoke<number | null>('take_open_request'),

  /** 已是最新时返回 null，无法得知时抛出错误。 */
  checkUpdate: () => invoke<UpdateInfo | null>('check_update'),
  downloadUpdate: () => invoke<void>('download_update'),
  /** 成功后应用会退出或重启。 */
  installUpdate: () => invoke<void>('install_update'),
  openReleasePage: () => invoke<void>('open_release_page'),

  // 以下仅用于 Android。
  openInstallSettings: () => invoke<void>('open_install_settings'),
  requestNotifications: () => invoke<void>('request_notifications'),
  openBatterySettings: () => invoke<void>('open_battery_settings'),
  leave: () => invoke<void>('leave'),
}
