import type { Page } from '@playwright/test'

export interface Options {
  vault?: string
  accounts?: number
  mobile?: boolean
  /** 每个账号收件箱中的邮件数。 */
  messages?: number
  /** 命令名对应的错误代号，命中一次后失效。 */
  errors?: Record<string, string>
  discovery?: unknown
  /** 用户点击通知后要打开的邮件。 */
  openRequest?: number
  /** 检查到的新版本，省略时表示已是最新。 */
  update?: { version?: string; installable?: boolean; notice?: string | null }
  checkUpdates?: boolean
  /** 全部账号使用的代理。 */
  proxy?: { host: string; port: number; username: string | null }
  skippedVersion?: string
}

export interface Call {
  command: string
  args: any
}

/** 在页面中放入模拟的 Rust 端。 */
export async function open(page: Page, options: Options = {}) {
  await page.addInitScript(install, options)
  await page.goto('/')
}

export function calls(page: Page, command: string): Promise<any[]> {
  return page.evaluate(
    (name) =>
      (window as any).backend.calls
        .filter((call: Call) => call.command === name)
        .map((call: Call) => call.args),
    command,
  )
}

export function emit(page: Page, event: string, payload: unknown) {
  return page.evaluate(([name, data]) => (window as any).backend.emit(name, data), [
    event,
    payload,
  ] as const)
}

/** 在页面内运行，不能引用外部变量。 */
function install(options: Options) {
  const endpoint = (host: string, port: number) => ({ host, port, security: 'tls' })
  const account = (id: number, email: string) => ({
    id,
    email,
    displayName: null,
    user: email,
    imap: endpoint('imap.example.com', 993),
    smtp: endpoint('smtp.example.com', 465),
    auth: { kind: 'password' },
    proxy: options.proxy ?? null,
    enabled: true,
    useIdle: true,
  })
  const accounts: any[] = []
  const folders: Record<number, any[]> = {}
  let messages: any[] = []
  let vault = options.vault ?? 'unlocked'
  const errors = { ...options.errors }
  const calls: any[] = []
  const callbacks = new Map<number, (data: unknown) => void>()
  /** 插件事件经由通道投递，`sent` 是通道中下一条消息的序号。 */
  const listeners: { event: string; handler: number; sent?: number }[] = []
  let nextId = 1

  const addAccount = (email: string) => {
    const id = accounts.length + 1
    accounts.push(account(id, email))
    const folder = (n: number, name: string, role: string | null) => ({
      id: id * 10 + n,
      accountId: id,
      path: name,
      name,
      role,
      selectable: true,
      hasMore: role === 'inbox',
    })
    folders[id] = [folder(1, 'Trash', 'trash'), folder(2, 'Work', null), folder(0, 'INBOX', 'inbox')]
    for (let n = 0; n < (options.messages ?? 3); n++) {
      messages.push({
        id: id * 10_000 + n,
        accountId: id,
        folderId: id * 10,
        from: { name: `Sender ${id}-${n}`, address: `s${n}@example.com` },
        to: [{ address: email }],
        subject: `Subject ${id}-${n}`,
        date: Date.UTC(2026, 0, 2) - n * 60_000 - id,
        preview: 'preview',
        isRead: false,
        isFlagged: false,
        hasAttachments: n === 0,
      })
    }
    return accounts.at(-1)
  }
  for (let n = 1; n <= (options.accounts ?? 1); n++) addAccount(`me${n}@example.com`)

  const emit = (event: string, payload: unknown) => {
    for (const listener of listeners) {
      if (listener.event !== event) continue
      const data =
        listener.sent === undefined
          ? { event, id: 0, payload }
          : { index: listener.sent++, message: payload }
      callbacks.get(listener.handler)?.(data)
    }
  }
  const changed = (ids: number[]) => {
    for (const folder of new Set(messages.filter((m) => ids.includes(m.id)).map((m) => m.folderId))) {
      emit('engine', { kind: 'messagesChanged', accountId: Math.floor(folder / 10), folderId: folder })
    }
  }
  const update = (ids: number[], change: object) => {
    messages = messages.map((m) => (ids.includes(m.id) ? { ...m, ...change } : m))
    changed(ids)
  }

  const handlers: Record<string, (args: any) => unknown> = {
    status: () => ({
      vault,
      selfTest: false,
      preferences: {
        language: null,
        closeToTray: true,
        notifications: true,
        realtime: false,
        remoteImages: false,
        verboseLog: false,
        checkUpdates: options.checkUpdates ?? true,
        skippedVersion: options.skippedVersion ?? null,
      },
      version: '0.0.0',
      mobile: options.mobile ?? false,
    }),
    unlock_with_passphrase: () => void (vault = 'unlocked'),
    create_passphrase: () => void (vault = 'unlocked'),
    use_session_only: () => void (vault = 'unlocked'),
    reset_vault: () => (vault = 'unlocked'),
    accounts: () => accounts,
    account_states: () => Object.fromEntries(accounts.map((a) => [a.id, { kind: 'watching' }])),
    discover: () => options.discovery ?? null,
    oauth_option: () => null,
    add_with_password: ({ email }) => {
      const added = addAccount(email)
      emit('engine', { kind: 'accountsChanged' })
      return added
    },
    add_with_oauth: () => new Promise((_, reject) => (cancel = () => reject({ code: 'cancelled', message: '' }))),
    cancel_authorization: () => cancel(),
    folders: ({ account: id }) =>
      folders[id]!.map((f) => ({
        ...f,
        unread: messages.filter((m) => m.folderId === f.id && !m.isRead).length,
      })),
    messages: ({ query: { scope, unreadOnly, flaggedOnly, before, limit } }) =>
      messages
        .filter((m) =>
          scope.kind === 'folder'
            ? m.folderId === scope.id
            : m.folderId % 10 === 0 && (scope.kind === 'unified' || m.accountId === scope.id),
        )
        .filter((m) => (!unreadOnly || !m.isRead) && (!flaggedOnly || m.isFlagged))
        .sort((a, b) => b.date - a.date || b.id - a.id)
        .filter((m) => !before || m.date < before[0] || (m.date === before[0] && m.id < before[1]))
        .slice(0, limit),
    open_message: ({ id, remoteImages }) => ({
      detail: {
        ...messages.find((m) => m.id === id),
        cc: [],
        replyTo: [],
        attachments: [
          { id: 1, fileName: 'report.pdf', contentType: 'application/pdf', size: 2048, inline: false },
          { id: 2, fileName: 'logo.png', contentType: 'image/png', size: 10, inline: true },
        ],
      },
      url: `about:blank#${id}`,
      blockedImages: !remoteImages,
    }),
    set_read: ({ ids, read }) => update(ids, { isRead: read }),
    set_flagged: ({ ids, flagged }) => update(ids, { isFlagged: flagged }),
    move_messages: ({ ids, folder }) => update(ids, { folderId: folder }),
    delete_messages: ({ ids }) => {
      changed(ids)
      messages = messages.filter((m) => !ids.includes(m.id))
    },
    save_attachment: () => true,
    pick_files: () => [{ id: 'f1', name: 'photo.jpg', size: 4096 }],
    export_data: () => true,
    pick_import: () => ({ id: 'i1', name: 'mailaggregator-20261218.json', size: 0 }),
    import_data: () => ({
      accountsAdded: 2,
      accountsExisting: ['a1@example.com'],
      accountsUnsupported: [],
      reloginAdvised: ['me@outlook.com'],
      reloginRequired: [],
      totpAdded: 3,
      totpExisting: 0,
    }),
    prepare_reply: ({ id, kind }) => ({
      accountId: messages.find((m) => m.id === id).accountId,
      to: 'Sender <s@example.com>',
      cc: '',
      subject: 'Re: Subject',
      quote: { messageId: id, kind },
      attachments: [],
    }),
    send: () => 'saved',
    ai_settings: () => ({
      baseUrl: '',
      model: '',
      language: 'English',
      translatePrompt: '',
      summarizePrompt: '',
      hasKey: true,
    }),
    ask_ai: () => ({ url: 'about:blank#ai', truncated: true }),
    totp_codes: () => [
      { id: 1, issuer: 'Demo', label: 'me', algorithm: 'SHA1', digits: 6, period: 30, code: '123456', expiresAt: Date.now() + 30_000 },
    ],
    take_open_request: () => {
      const id = openRequest
      openRequest = undefined
      return id
    },
    check_update: () =>
      (window as any).nextUpdate ??
      (options.update ? { version: '9.0.0', installable: true, notice: null, ...options.update } : null),
    // 由测试决定何时完成。
    download_update: () => new Promise<void>((resolve) => ((window as any).downloaded = resolve)),
    'plugin:app|register_listener': ({ event, handler }) =>
      void listeners.push({ event, handler: handler.id, sent: 0 }),
    'plugin:event|listen': ({ event, handler }) => {
      listeners.push({ event, handler })
      return handler
    },
  }
  let cancel = () => {}
  let openRequest = options.openRequest

  const invoke = async (command: string, args: any = {}) => {
    calls.push({ command, args: JSON.parse(JSON.stringify(args)) })
    const code = errors[command]
    if (code) {
      delete errors[command]
      throw { code, message: `detail of ${code}` }
    }
    return structuredClone(await handlers[command]?.(args)) ?? null
  }

  Object.assign(window, {
    backend: { calls, emit },
    __TAURI_INTERNALS__: {
      invoke,
      metadata: {
        currentWindow: { label: 'main' },
        currentWebview: { label: 'main', windowLabel: 'main' },
      },
      transformCallback: (callback: (data: unknown) => void) => {
        callbacks.set(nextId, callback)
        return nextId++
      },
    },
  })
}
