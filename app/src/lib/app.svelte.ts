import { onBackButtonPress } from '@tauri-apps/api/app'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { SvelteSet } from 'svelte/reactivity'
import {
  api,
  type Account,
  type AccountState,
  type Attachment,
  type EngineEvent,
  type Folder,
  type Message,
  type OpenedMessage,
  type Preferences,
  type Quote,
  type ReplyKind,
  type Scope,
  type Status,
  type UpdateInfo,
  type UpdateProgress,
} from './api'
import { parseMailto, sortFolders } from './format'
import { applyLanguage, failure, t, type Failure } from './locale.svelte'

const PAGE = 100
const DAY = 24 * 60 * 60 * 1000

export interface ComposeSeed {
  accountId: number
  to: string
  cc: string
  bcc: string
  subject: string
  text: string
  quote: Quote | null
  attachments: Attachment[]
}

export type Dialog =
  | { kind: 'compose'; seed: ComposeSeed }
  | { kind: 'addAccount' }
  | { kind: 'account'; id: number }
  | { kind: 'settings'; tab: 'general' | 'ai' | 'transfer' }
  | { kind: 'totp' }
  | { kind: 'update' }
  | { kind: 'move'; ids: number[]; accountId: number; folderId: number }

export interface Toast {
  id: number
  kind: 'info' | 'error'
  text: string
  detail: string
}

export interface Question {
  text: string
  confirm: string
  danger: boolean
  answer: (yes: boolean) => void
}

class App {
  status: Status | undefined = $state()
  startError = $state('')
  accounts: Account[] = $state([])
  states: Record<number, AccountState> = $state({})
  folders: Record<number, Folder[]> = $state({})

  scope: Scope = $state({ kind: 'unified' })
  unreadOnly = $state(false)
  flaggedOnly = $state(false)
  messages: Message[] = $state.raw([])
  /** 本地没有更多邮件，只能向服务器请求更早的。 */
  atEnd = $state(true)
  loaded = $state(false)
  syncing = $state(false)
  loadingOlder = $state(false)
  readonly checked = new SvelteSet<number>()

  openId: number | undefined = $state()
  opened: OpenedMessage | undefined = $state.raw()
  openFailure: Failure | undefined = $state()
  /** 手机上一次只显示一栏。 */
  pane: 'folders' | 'list' | 'reader' = $state('list')

  dialog: Dialog | undefined = $state()
  question: Question | undefined = $state()
  toasts: Toast[] = $state([])
  /** 浏览器没能自动打开时，需要用户手动访问的授权地址。 */
  browserUrl = $state('')

  /** 检查到的新版本，包括用户选择跳过的。 */
  update: UpdateInfo | undefined = $state()
  updateStage: 'idle' | 'downloading' | 'ready' | 'installing' = $state('idle')
  updateProgress: UpdateProgress | undefined = $state()
  checkingUpdate = $state(false)

  #updateTimer: ReturnType<typeof setInterval> | undefined
  #installTurn = 0
  #nextToast = 0
  #openTurn = 0
  #listTurn = 0
  #timers = new Map<string, ReturnType<typeof setTimeout>>()

  // ---- 启动 ----

  async start() {
    this.startError = ''
    try {
      const status = await api.status()
      this.status = status
      await api.setLocale(applyLanguage(status.preferences.language))
      if (status.selfTest) return
      await this.#listen()
      await this.refresh()
      await this.#openRequested()
      this.#watchUpdates()
    } catch (error) {
      const { text, detail } = failure(error)
      this.startError = detail || text
    }
  }

  async #listen() {
    const window = getCurrentWebviewWindow()
    await Promise.all([
      window.listen<EngineEvent>('engine', ({ payload }) => this.#onEvent(payload)),
      window.listen('refresh', () => void this.refresh()),
      window.listen('open-request', () => void this.act(() => this.#openRequested())),
      window.listen<string>('compose', ({ payload }) => this.composeTo(payload)),
      window.listen<UpdateProgress>('update-progress', ({ payload }) => {
        this.updateProgress = payload
      }),
      window.listen<string>('browser-failed', ({ payload }) => this.#browserFailed(payload)),
    ])
    globalThis.addEventListener('online', () => void api.networkChanged())
    if (this.status?.mobile) await onBackButtonPress(() => void this.back())
  }

  /** 打开用户在通知中点击的邮件。 */
  async #openRequested() {
    const id = await api.takeOpenRequest()
    // 不打断正在写的邮件或填写的设置，邮件仍在列表中。
    if (id !== null && !this.dialog) await this.open(id)
  }

  /** Android 返回键：逐层退出，最后回到桌面。 */
  async back() {
    const dialog = [...document.querySelectorAll<HTMLDialogElement>('dialog[open]')].at(-1)
    // 与按下 Esc 相同，由各对话框决定是否需要确认。
    if (dialog) dialog.dispatchEvent(new Event('cancel', { cancelable: true }))
    else if (this.pane === 'reader') this.closeMessage()
    else if (this.pane === 'folders') this.pane = 'list'
    else if (this.checked.size) this.checked.clear()
    else if (this.status?.vault === 'unlocked' && this.scope.kind !== 'unified') {
      await this.act(() => this.show({ kind: 'unified' }))
    } else await api.leave()
  }

  #onEvent(event: EngineEvent) {
    switch (event.kind) {
      case 'accountsChanged':
        this.#soon('accounts', () => this.refresh())
        break
      case 'accountState':
        this.states[event.accountId] = event.state
        break
      case 'foldersChanged':
        this.#soon(`folders${event.accountId}`, () => this.#loadFolders(event.accountId))
        break
      case 'messagesChanged':
        this.#soon(`folders${event.accountId}`, () => this.#loadFolders(event.accountId))
        if (this.#shows(event.accountId, event.folderId)) {
          this.#soon('messages', () => this.reload())
        }
        break
      case 'newMail':
        break
    }
  }

  /** 同步期间事件很密集，合并短时间内的重复刷新。 */
  #soon(key: string, run: () => Promise<void>) {
    if (this.#timers.has(key)) return
    const timer = setTimeout(() => {
      this.#timers.delete(key)
      run().catch((error: unknown) => this.fail(error))
    }, 150)
    this.#timers.set(key, timer)
  }

  #shows(account: number, folder: number): boolean {
    const { scope } = this
    if (scope.kind === 'folder') return scope.id === folder
    return scope.kind === 'unified' || scope.id === account
  }

  #browserFailed(url: string) {
    if (this.dialog?.kind === 'addAccount' || this.dialog?.kind === 'account') {
      this.browserUrl = url
    } else {
      this.notify(t('account.browserFailed'), 'error', url)
    }
  }

  // ---- 数据 ----

  async refresh() {
    const [accounts, states] = await Promise.all([api.accounts(), api.accountStates()])
    this.accounts = accounts
    this.states = states
    this.#askForNotifications()
    await Promise.all(accounts.map((account) => this.#loadFolders(account.id)))
    for (const id of Object.keys(this.folders).map(Number)) {
      if (!accounts.some((account) => account.id === id)) delete this.folders[id]
    }
    const { scope } = this
    const exists =
      scope.kind === 'unified' ||
      (scope.kind === 'account' && accounts.some((account) => account.id === scope.id)) ||
      (scope.kind === 'folder' && this.folder(scope.id) !== undefined)
    if (exists) await this.reload()
    else await this.show({ kind: 'unified' })
  }

  #asked = false

  /** 有了账号才请求通知权限，此时用户明白它的用途。系统会忽略多余的请求。 */
  #askForNotifications() {
    const { status } = this
    if (this.#asked || !status?.mobile || !status.preferences.notifications) return
    if (!this.accounts.length) return
    this.#asked = true
    void api.requestNotifications()
  }

  async #loadFolders(account: number) {
    this.folders[account] = sortFolders(await api.folders(account))
  }

  folder(id: number): Folder | undefined {
    return Object.values(this.folders)
      .flat()
      .find((folder) => folder.id === id)
  }

  account(id: number): Account | undefined {
    return this.accounts.find((account) => account.id === id)
  }

  inbox(account: number): Folder | undefined {
    return this.folders[account]?.find((folder) => folder.role === 'inbox')
  }

  get unifiedUnread(): number {
    return this.accounts
      .filter((account) => account.enabled)
      .reduce((sum, account) => sum + (this.inbox(account.id)?.unread ?? 0), 0)
  }

  /** 当前范围涉及的服务器文件夹。 */
  get #sources(): Folder[] {
    const { scope } = this
    if (scope.kind === 'folder') return [this.folder(scope.id)].filter((f) => f !== undefined)
    return this.accounts
      .filter((a) => (scope.kind === 'unified' ? a.enabled : a.id === scope.id))
      .map((a) => this.inbox(a.id))
      .filter((f) => f !== undefined)
  }

  get hasOlder(): boolean {
    return this.atEnd && this.#sources.some((folder) => folder.hasMore)
  }

  async show(scope: Scope) {
    this.scope = scope
    this.pane = 'list'
    this.checked.clear()
    this.closeMessage()
    this.messages = []
    this.loaded = false
    await this.reload()
  }

  async filter(change: { unreadOnly?: boolean; flaggedOnly?: boolean }) {
    Object.assign(this, change)
    this.checked.clear()
    this.messages = []
    await this.reload()
  }

  #query(before: Message | undefined) {
    return api.messages({
      scope: this.scope,
      unreadOnly: this.unreadOnly,
      flaggedOnly: this.flaggedOnly,
      before: before ? [before.date, before.id] : null,
      limit: PAGE,
    })
  }

  /** 重新读取列表，保持已经加载的长度。 */
  async reload() {
    const turn = ++this.#listTurn
    const wanted = Math.max(this.messages.length, 1)
    let list: Message[] = []
    let atEnd = false
    while (!atEnd && list.length < wanted) {
      const page = await this.#query(list.at(-1))
      if (turn !== this.#listTurn) return
      list = list.concat(page)
      atEnd = page.length < PAGE
    }
    this.messages = this.#keepOpened(list)
    this.atEnd = atEnd
    this.loaded = true
    const known = new Set(list.map((message) => message.id))
    for (const id of this.checked) if (!known.has(id)) this.checked.delete(id)
  }

  /** 只看未读时，正在阅读的邮件已变为已读，但不能从列表中突然消失。 */
  #keepOpened(list: Message[]): Message[] {
    const detail = this.opened?.detail
    if (!detail || !(this.unreadOnly || this.flaggedOnly)) return list
    if (!this.#shows(detail.accountId, detail.folderId)) return list
    if (!this.messages.some((m) => m.id === detail.id)) return list
    if (list.some((m) => m.id === detail.id)) return list
    const at = list.findIndex((m) => m.date < detail.date)
    return at < 0 ? [...list, detail] : [...list.slice(0, at), detail, ...list.slice(at)]
  }

  async more() {
    if (this.atEnd) return
    const turn = this.#listTurn
    const page = await this.#query(this.messages.at(-1))
    if (turn !== this.#listTurn) return
    this.#listTurn++
    this.messages = this.messages.concat(page)
    this.atEnd = page.length < PAGE
  }

  async loadOlder() {
    if (this.loadingOlder) return
    this.loadingOlder = true
    const folders = this.#sources.filter((folder) => folder.hasMore)
    const results = await Promise.allSettled(folders.map((folder) => api.loadOlder(folder.id)))
    this.loadingOlder = false
    this.#report(results)
    await this.act(() => this.refresh().then(() => this.more()))
  }

  async sync() {
    if (this.syncing) return
    this.syncing = true
    const { scope } = this
    const jobs =
      scope.kind === 'folder'
        ? [api.syncFolder(scope.id)]
        : this.accounts
            .filter((a) => (scope.kind === 'unified' ? a.enabled : a.id === scope.id))
            .map((account) => api.syncAccount(account.id))
    this.#report(await Promise.allSettled(jobs))
    this.syncing = false
  }

  #report(results: PromiseSettledResult<unknown>[]) {
    const failed = results.find((result) => result.status === 'rejected')
    if (failed) this.fail(failed.reason)
  }

  // ---- 阅读和操作 ----

  async open(id: number, remoteImages = this.status?.preferences.remoteImages ?? false) {
    const turn = ++this.#openTurn
    if (this.openId !== id) this.opened = undefined
    this.openId = id
    this.openFailure = undefined
    this.pane = 'reader'
    try {
      const opened = await api.openMessage(id, remoteImages)
      if (turn !== this.#openTurn) return
      this.opened = opened
      if (!opened.detail.isRead) void this.setRead([id], true)
    } catch (error) {
      if (turn === this.#openTurn) this.openFailure = failure(error)
    }
  }

  closeMessage() {
    this.#openTurn++
    this.openId = undefined
    this.opened = undefined
    this.openFailure = undefined
    if (this.pane === 'reader') this.pane = 'list'
  }

  /** 打开相邻的邮件。 */
  step(offset: 1 | -1) {
    const index = this.messages.findIndex((message) => message.id === this.openId)
    const next = this.messages[index < 0 ? 0 : index + offset]
    if (next) void this.open(next.id)
  }

  setRead(ids: number[], isRead: boolean) {
    this.#patch(ids, { isRead })
    return this.#change(() => api.setRead(ids, isRead))
  }

  setFlagged(ids: number[], isFlagged: boolean) {
    this.#patch(ids, { isFlagged })
    return this.#change(() => api.setFlagged(ids, isFlagged))
  }

  #patch(ids: number[], change: Partial<Message>) {
    this.messages = this.messages.map((m) => (ids.includes(m.id) ? { ...m, ...change } : m))
    if (this.opened && ids.includes(this.opened.detail.id)) {
      this.opened = { ...this.opened, detail: { ...this.opened.detail, ...change } }
    }
  }

  /** 界面已经提前更新，失败时恢复为实际状态。 */
  async #change(run: () => Promise<void>) {
    if (await this.act(run)) return
    await this.act(() => this.reload())
    if (this.openId !== undefined && this.opened) {
      const actual = this.messages.find((message) => message.id === this.openId)
      if (actual) this.#patch([actual.id], { isRead: actual.isRead, isFlagged: actual.isFlagged })
    }
  }

  async remove(ids: number[]) {
    const inTrash = this.messages
      .concat(this.opened?.detail ?? [])
      .some((m) => ids.includes(m.id) && this.folder(m.folderId)?.role === 'trash')
    if (
      inTrash &&
      !(await this.ask(t('message.delete.permanent', { count: ids.length }), t('common.delete')))
    ) {
      return
    }
    try {
      await api.deleteMessages(ids, false)
    } catch (error) {
      if (failure(error).code !== 'no_trash') return this.fail(error)
      if (!(await this.ask(t('message.delete.noTrash'), t('common.delete')))) return
      if (!(await this.act(() => api.deleteMessages(ids, true)))) return
    }
    this.#gone(ids)
  }

  async move(ids: number[], folder: number) {
    if (await this.act(() => api.moveMessages(ids, folder))) this.#gone(ids)
  }

  /** 邮件离开列表后，接着显示下一封。 */
  #gone(ids: number[]) {
    const index = this.messages.findIndex((message) => message.id === this.openId)
    const rest = this.messages.filter((message) => !ids.includes(message.id))
    const wasOpen = this.openId !== undefined && ids.includes(this.openId)
    this.messages = rest
    for (const id of ids) this.checked.delete(id)
    if (!wasOpen) return
    const wide = this.pane !== 'reader' || matchMedia('(min-width: 761px)').matches
    const next = rest[Math.min(index, rest.length - 1)]
    if (wide && index >= 0 && next) void this.open(next.id)
    else this.closeMessage()
  }

  startMove(messages: Message[]) {
    const [first] = messages
    if (!first) return
    if (messages.some((message) => message.accountId !== first.accountId)) {
      return this.notify(t('message.move.sameAccount'))
    }
    this.dialog = {
      kind: 'move',
      ids: messages.map((message) => message.id),
      accountId: first.accountId,
      folderId: first.folderId,
    }
  }

  // ---- 写信 ----

  compose(seed: Partial<ComposeSeed> = {}) {
    const { scope } = this
    const current =
      scope.kind === 'account'
        ? scope.id
        : scope.kind === 'folder'
          ? this.folder(scope.id)?.accountId
          : undefined
    const accountId = current ?? this.accounts.find((a) => a.enabled)?.id ?? this.accounts[0]?.id
    if (accountId === undefined) {
      this.dialog = { kind: 'addAccount' }
      return
    }
    this.dialog = {
      kind: 'compose',
      seed: {
        accountId,
        to: '',
        cc: '',
        bcc: '',
        subject: '',
        text: '',
        quote: null,
        attachments: [],
        ...seed,
      },
    }
  }

  composeTo(link: string) {
    // 正在写的邮件不能被邮件里的链接替换。
    if (this.dialog) return
    const { body, ...fields } = parseMailto(link)
    const accountId = this.opened?.detail.accountId
    this.compose({ ...fields, text: body, ...(accountId !== undefined && { accountId }) })
  }

  async reply(id: number, kind: ReplyKind) {
    await this.act(async () => this.compose(await api.prepareReply(id, kind)))
  }

  // ---- 设置 ----

  async savePreferences(change: Partial<Preferences>) {
    if (!this.status) return
    const preferences = { ...this.status.preferences, ...change }
    await this.act(async () => {
      await api.savePreferences(preferences)
      if (this.status) this.status.preferences = preferences
      await api.setLocale(applyLanguage(preferences.language))
      if (this.status?.mobile && (change.notifications || change.realtime)) {
        await api.requestNotifications()
      }
    })
  }

  // ---- 更新 ----

  /** 需要提示用户的新版本。 */
  get newVersion(): string | undefined {
    const version = this.update?.version
    // 已跳过的版本也可以手动更新，此后必须能找到它。
    if (this.updateStage !== 'idle') return version
    return version === this.status?.preferences.skippedVersion ? undefined : version
  }

  /** 启动时检查一次。关闭窗口后应用可能长期留在后台，因此之后每天再检查。 */
  #watchUpdates() {
    clearInterval(this.#updateTimer)
    const check = () => {
      if (this.status?.preferences.checkUpdates) void this.checkUpdate()
    }
    this.#updateTimer = setInterval(check, DAY)
    check()
  }

  /**
   * 用户主动检查时提供 `waiting`，总会得到结果，包括已跳过的版本。它表示用户是否还在原处等待：
   * 检查可能需要很久，不能用更新对话框顶掉此时正在写的邮件。
   * 自动检查失败只由核心记录日志。
   */
  async checkUpdate(waiting?: () => boolean) {
    const manual = waiting !== undefined
    const show = () => {
      if (waiting?.()) this.dialog = { kind: 'update' }
      else if (manual) this.notify(t('update.available', { version: this.update?.version ?? '' }))
    }
    if (this.updateStage === 'downloading' || this.updateStage === 'installing') return show()
    if (this.checkingUpdate) return
    this.checkingUpdate = true
    try {
      const found = (await api.checkUpdate()) ?? undefined
      // 已下载的版本一直没有安装时，可能又有了更新的版本。等待期间用户也可能开始了下载。
      const downloaded = this.updateStage !== 'idle'
      if (this.updateStage === 'ready' && found && found.version !== this.update?.version) {
        this.update = found
        this.updateStage = 'idle'
      } else if (!downloaded) this.update = found
      if (this.update) show()
      else if (manual) this.notify(t('update.none'))
    } catch (error) {
      if (manual) this.fail(error)
    } finally {
      this.checkingUpdate = false
    }
  }

  /** 下载并安装。用户中途关闭对话框后只下载，以免打断正在写的邮件。 */
  async startUpdate() {
    if (this.updateStage === 'idle') {
      this.updateStage = 'downloading'
      this.updateProgress = undefined
      try {
        await api.downloadUpdate()
      } catch (error) {
        this.updateStage = 'idle'
        if (failure(error).code !== 'update_permission') return this.fail(error)
        if (await this.ask(t('update.permission'), t('update.permission.open'), false)) {
          await this.act(api.openInstallSettings)
        }
        return
      }
      this.updateStage = 'ready'
      if (this.dialog?.kind !== 'update') return
    }
    if (this.updateStage === 'downloading') return
    // 手机上可以重复点击：系统窗口被划掉后不会有结果。
    const turn = ++this.#installTurn
    this.updateStage = 'installing'
    await this.act(api.installUpdate)
    // 成功时应用随即退出。
    if (turn === this.#installTurn) this.updateStage = 'ready'
  }

  async skipUpdate() {
    const version = this.update?.version
    if (version) await this.savePreferences({ skippedVersion: version })
    this.dialog = undefined
  }

  // ---- 提示 ----

  /** 执行操作，失败时显示原因。返回是否成功。 */
  async act(run: () => unknown): Promise<boolean> {
    try {
      await run()
      return true
    } catch (error) {
      this.fail(error)
      return false
    }
  }

  fail(error: unknown) {
    const { code, text, detail } = failure(error)
    if (code !== 'cancelled') this.notify(text, 'error', detail)
  }

  notify(text: string, kind: Toast['kind'] = 'info', detail = '') {
    if (this.toasts.some((toast) => toast.text === text && toast.detail === detail)) return
    const id = ++this.#nextToast
    this.toasts.push({ id, kind, text, detail })
    setTimeout(() => this.dismiss(id), kind === 'error' ? 12_000 : 4_000)
  }

  dismiss(id: number) {
    this.toasts = this.toasts.filter((toast) => toast.id !== id)
  }

  ask(text: string, confirm: string, danger = true): Promise<boolean> {
    this.question?.answer(false)
    return new Promise((resolve) => {
      this.question = {
        text,
        confirm,
        danger,
        answer: (yes) => {
          this.question = undefined
          resolve(yes)
        },
      }
    })
  }
}

export const app = new App()
