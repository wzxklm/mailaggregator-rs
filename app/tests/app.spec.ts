import { expect, test, type Page } from '@playwright/test'
import { calls, emit, open } from './backend'

const rows = (page: Page) => page.locator('li[data-id]')
const row = (page: Page, subject: string) => rows(page).filter({ hasText: subject })
/** 账号的文件夹默认收起。 */
const expand = (page: Page, account = 1) =>
  page.getByRole('button', { name: `展开文件夹 me${account}@example.com` }).click()
const reader = (page: Page) => page.getByRole('article')

test.beforeEach(({ page }) => {
  page.on('pageerror', (error) => {
    throw error
  })
})

test('reads a message and marks it as read', async ({ page }) => {
  await open(page, { accounts: 2 })
  await expect(rows(page)).toHaveCount(6)
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()

  await expect(reader(page).getByRole('heading', { name: 'Subject 1-0' })).toBeVisible()
  await expect(row(page, 'Subject 1-0')).not.toHaveClass(/unread/)
  expect(await calls(page, 'set_read')).toEqual([{ ids: [10_000], read: true }])
  // 内嵌图片不作为附件列出。
  await expect(reader(page).getByText('report.pdf')).toBeVisible()
  await expect(reader(page).getByText('logo.png')).toHaveCount(0)
  await expect(page.locator('iframe')).toHaveAttribute('sandbox', '')

  await page.getByRole('button', { name: '加载图片' }).click()
  await expect(page.getByRole('button', { name: '加载图片' })).toHaveCount(0)
  expect((await calls(page, 'open_message')).at(-1)).toEqual({ id: 10_000, remoteImages: true })
})

test('keeps the open message in the list while showing unread only', async ({ page }) => {
  await open(page)
  await page.getByRole('button', { name: '未读', exact: true }).click()
  await row(page, 'Subject 1-1').getByText('Subject 1-1').click()
  await expect(row(page, 'Subject 1-1')).not.toHaveClass(/unread/)
  await page.waitForTimeout(400)
  await expect(rows(page)).toHaveCount(3)
  await row(page, 'Subject 1-2').getByText('Subject 1-2').click()
  await expect(reader(page).getByRole('heading', { name: 'Subject 1-2' })).toBeVisible()
  await expect(rows(page)).toHaveCount(2)
})

test('loads every page without gaps or duplicates', async ({ page }) => {
  await open(page, { messages: 250 })
  await expect(rows(page)).toHaveCount(100)
  const list = page.locator('ul')
  for (const count of [200, 250]) {
    await list.evaluate((node) => node.scrollTo(0, node.scrollHeight))
    await expect(rows(page)).toHaveCount(count)
  }
  // 刷新后仍保持已加载的数量。
  await emit(page, 'engine', { kind: 'messagesChanged', accountId: 1, folderId: 10 })
  await page.waitForTimeout(400)
  await expect(rows(page)).toHaveCount(250)
  const ids = await rows(page).evaluateAll((nodes) => nodes.map((n) => n.getAttribute('data-id')))
  expect(new Set(ids).size).toBe(250)
  await page.getByRole('button', { name: '加载更早的邮件' }).click()
  expect(await calls(page, 'load_older')).toEqual([{ folder: 10 }])
})

test('restores the list when the server refuses a change', async ({ page }) => {
  await open(page, { errors: { set_flagged: 'server_rejected' } })
  await row(page, 'Subject 1-0').getByRole('button', { name: '加星标' }).click()
  await expect(page.getByText('服务器拒绝了此操作')).toBeVisible()
  await expect(row(page, 'Subject 1-0').getByRole('button', { name: '加星标' })).toBeVisible()
})

test('deletes permanently only after asking', async ({ page }) => {
  await open(page, { errors: { delete_messages: 'no_trash' } })
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await reader(page).getByRole('button', { name: '删除' }).click()
  const question = page.getByRole('dialog')
  await question.getByRole('button', { name: '取消' }).click()
  await expect(rows(page)).toHaveCount(3)
  expect(await calls(page, 'delete_messages')).toEqual([{ ids: [10_000], permanent: false }])

  await reader(page).getByRole('button', { name: '删除' }).click()
  await expect(rows(page)).toHaveCount(2)
  await expect(reader(page).getByRole('heading', { name: 'Subject 1-1' })).toBeVisible()
})

test('asks before deleting from the trash', async ({ page }) => {
  await open(page)
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await reader(page).getByRole('button', { name: '移动' }).click()
  await page.getByRole('dialog').getByRole('button', { name: '已删除' }).click()
  await expand(page)
  await page.getByRole('navigation').getByRole('button', { name: '已删除' }).click()
  await row(page, 'Subject 1-0').getByRole('checkbox').check()
  await page.getByRole('button', { name: '删除', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('永久删除')
  expect(await calls(page, 'delete_messages')).toEqual([])
  await page.getByRole('dialog').getByRole('button', { name: '删除' }).click()
  await expect(rows(page)).toHaveCount(0)
})

test('moves mail only within one account', async ({ page }) => {
  await open(page, { accounts: 2 })
  await row(page, 'Subject 1-0').getByRole('checkbox').check()
  await row(page, 'Subject 2-0').getByRole('checkbox').check()
  await page.getByRole('button', { name: '移动' }).click()
  await expect(page.getByText('只能同时移动同一个账号的邮件')).toBeVisible()
  await row(page, 'Subject 2-0').getByRole('checkbox').uncheck()
  await page.getByRole('button', { name: '移动' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Work' }).click()
  await expect(rows(page)).toHaveCount(5)
  expect(await calls(page, 'move_messages')).toEqual([{ ids: [10_000], folder: 12 }])
})

test('sends what the user edited and keeps the draft on failure', async ({ page }) => {
  await open(page, { errors: { send: 'smtp_network' } })
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await reader(page).getByRole('button', { name: '回复', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: '写信' })
  await expect(dialog.getByLabel('正文')).toBeFocused()
  await dialog.getByLabel('正文').fill('你好')
  await dialog.getByLabel('收件人').fill('other@example.com')
  await dialog.getByRole('button', { name: '添加附件' }).click()
  await expect(dialog.getByText('photo.jpg')).toBeVisible()
  await dialog.getByRole('button', { name: '发送' }).click()
  await expect(dialog.getByText('无法连接发信服务器')).toBeVisible()
  await expect(dialog.getByLabel('正文')).toHaveValue('你好')

  await dialog.getByRole('button', { name: '发送' }).click()
  await expect(page.getByText('邮件已发送')).toBeVisible()
  await expect(dialog).toHaveCount(0)
  expect((await calls(page, 'send')).at(-1)).toEqual({
    draft: {
      accountId: 1,
      to: 'other@example.com',
      cc: '',
      bcc: '',
      subject: 'Re: Subject',
      text: '你好',
      quote: { messageId: 10_000, kind: 'reply' },
      language: 'zh',
      forwarded: [],
    },
    files: ['f1'],
  })
})

test('does not lose a draft by accident', async ({ page }) => {
  await open(page)
  await emit(page, 'compose', 'mailto:a@example.com?subject=Hi')
  const dialog = page.getByRole('dialog', { name: '写信' })
  await expect(dialog.getByLabel('主题')).toHaveValue('Hi')
  await dialog.getByLabel('正文').fill('draft')
  await page.keyboard.press('Escape')
  await page.getByRole('dialog', { name: '放弃' }).getByRole('button', { name: '取消' }).click()
  await emit(page, 'compose', 'mailto:b@example.com')
  await expect(dialog.getByLabel('正文')).toHaveValue('draft')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: '放弃' }).click()
  await expect(dialog).toHaveCount(0)
})

test('adds an account with browser sign-in and lets the user cancel', async ({ page }) => {
  const server = (host: string) => ({ host, port: 993, security: 'tls' })
  await open(page, {
    accounts: 0,
    discovery: {
      imap: server('imap.gmail.com'),
      smtp: server('smtp.gmail.com'),
      user: 'me@gmail.com',
      needsConfirmation: false,
      oauth: { id: 'google', name: 'Gmail' },
      password: true,
    },
  })
  await page.getByRole('navigation').getByRole('button', { name: '添加账号' }).click()
  await page.getByLabel('邮箱地址').fill('me@gmail.com')
  await page.keyboard.press('Enter')
  await page.getByRole('button', { name: '用浏览器登录 Gmail' }).click()
  await emit(page, 'browser-failed', 'https://accounts.example/auth')
  await expect(page.getByLabel('复制地址')).toHaveValue('https://accounts.example/auth')
  await page.getByRole('button', { name: '取消' }).click()
  await expect(page.getByRole('button', { name: '用浏览器登录 Gmail' })).toBeVisible()
  expect((await calls(page, 'add_with_oauth'))[0].settings.auth).toEqual({
    kind: 'oauth',
    provider: 'google',
  })
})

test('requires servers from an unsafe lookup to be checked first', async ({ page }) => {
  const server = { host: 'mail.evil.example', port: 993, security: 'tls' }
  await open(page, {
    accounts: 0,
    discovery: { imap: server, smtp: server, user: 'me', needsConfirmation: true, oauth: null, password: true },
    errors: { add_with_password: 'login_rejected' },
  })
  await page.getByRole('navigation').getByRole('button', { name: '添加账号' }).click()
  await page.getByLabel('邮箱地址').fill('me@corp.example')
  await page.getByRole('button', { name: '继续' }).click()
  await page.getByLabel('密码或授权码').fill('secret')
  const login = page.getByRole('button', { name: '登录', exact: true })
  await expect(login).toBeDisabled()
  await page.getByLabel('我已核对服务器地址').check()
  await login.click()
  await expect(page.getByText('用户名或密码不正确')).toBeVisible()
  await login.click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(rows(page)).toHaveCount(3)
})

test('asks for consent before using an unencrypted connection', async ({ page }) => {
  await open(page, { accounts: 0 })
  await page.getByRole('navigation').getByRole('button', { name: '添加账号' }).click()
  await page.getByLabel('邮箱地址').fill('me@corp.example')
  await page.getByRole('button', { name: '继续' }).click()
  await expect(page.getByText('没有找到这个邮箱的服务器')).toBeVisible()
  const imap = page.getByRole('group', { name: '收信服务器' })
  await imap.getByLabel('地址').fill('mail.corp.example')
  await imap.getByLabel('加密方式').selectOption('plain')
  await expect(imap.getByLabel('端口')).toHaveValue('143')
  await page.getByRole('group', { name: '发信服务器' }).getByLabel('地址').fill('mail.corp.example')
  await page.getByLabel('密码或授权码').fill('secret')
  const login = page.getByRole('button', { name: '登录', exact: true })
  await expect(login).toBeDisabled()
  await page.getByLabel('我了解风险').check()
  await expect(login).toBeEnabled()
})

test('shows why an account stopped syncing', async ({ page }) => {
  await open(page)
  const state = { code: 'login_expired', message: 'expired', retryAt: null }
  await emit(page, 'engine', { kind: 'accountState', accountId: 1, state: { kind: 'needsLogin', ...state } })
  await page.getByRole('button', { name: '重新登录' }).click()
  await expect(page.getByRole('dialog')).toContainText('登录已失效，请重新登录')
})

test('creates a master password when there is no keystore', async ({ page }) => {
  await open(page, { vault: 'unavailable' })
  const create = page.getByRole('button', { name: '设置主密码' })
  await page.getByLabel('主密码').fill('long enough')
  await page.getByLabel('再输入一次').fill('different')
  await expect(create).toBeDisabled()
  await page.getByLabel('再输入一次').fill('long enough')
  await create.click()
  await expect(rows(page)).toHaveCount(3)
})

test('keeps asking after a wrong master password', async ({ page }) => {
  await open(page, {
    vault: 'passphrase_required',
    errors: { unlock_with_passphrase: 'wrong_passphrase' },
  })
  await page.getByLabel('主密码').fill('x')
  await page.keyboard.press('Enter')
  await expect(page.getByText('主密码不正确')).toBeVisible()
  await page.keyboard.press('Enter')
  await expect(rows(page)).toHaveCount(3)
})

test('explains AI problems and leads to the settings', async ({ page }) => {
  await open(page, { errors: { ask_ai: 'ai_not_configured' } })
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await reader(page).getByRole('button', { name: '总结' }).click()
  await reader(page).getByRole('button', { name: '配置 AI 服务' }).click()
  await page.getByLabel('服务地址').fill('https://ai.example/v1')
  await page.getByRole('button', { name: '保存' }).click()
  // 没有重新输入密钥时，必须保留原有的。
  expect((await calls(page, 'save_ai_settings'))[0].key).toBeNull()
  await reader(page).getByRole('button', { name: '翻译' }).click()
  await expect(page.getByText('只处理了开头部分')).toBeVisible()
  for (const frame of await page.locator('iframe').all()) {
    await expect(frame).toHaveAttribute('sandbox', '')
  }
})

test('switches language and copies a code', async ({ page }) => {
  await open(page)
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByLabel('语言').selectOption('en')
  await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible()
  expect((await calls(page, 'set_locale')).at(-1)).toEqual({ locale: 'en' })
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Two-step codes' }).click()
  await page.getByRole('button', { name: 'Copy code' }).click()
  expect(await calls(page, 'copy_secret')).toEqual([{ text: '123456' }])
  // 提示必须显示在对话框上方，并且可以点击。
  await page.getByText('Copied').click({ trial: true })
})

test('shows one pane at a time on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 780 })
  await open(page, { mobile: true })
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await expect(reader(page)).toBeVisible()
  await expect(rows(page).first()).toBeHidden()
  await page.getByRole('button', { name: '返回' }).click()
  await expect(reader(page)).toBeHidden()
  await page.getByRole('button', { name: '文件夹' }).click()
  await expand(page)
  await page.getByRole('button', { name: 'Work' }).click()
  await expect(page.getByText('没有邮件')).toBeVisible()
  const width = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(width).toBeLessThanOrEqual(390)
})

test('back button leaves one layer at a time', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 780 })
  await open(page, { mobile: true })
  await expect(rows(page)).toHaveCount(3)
  const back = () => emit(page, 'back-button', { canGoBack: false })

  await page.getByRole('button', { name: '写信' }).click()
  await page.getByLabel('主题').fill('draft')
  await back()
  // 未发送的内容需要确认，再按一次返回键表示继续编辑。
  await expect(page.locator('dialog.question')).toBeVisible()
  await back()
  await expect(page.locator('dialog.question')).toBeHidden()
  await expect(page.getByLabel('主题')).toHaveValue('draft')
  await back()
  await page.locator('dialog.question button').last().click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await expect(reader(page)).toBeVisible()
  await back()
  await expect(reader(page)).toBeHidden()

  await page.getByRole('button', { name: '文件夹' }).click()
  await expand(page)
  await page.getByRole('button', { name: 'Work' }).click()
  await expect(page.getByText('没有邮件')).toBeVisible()
  await back()
  await expect(rows(page)).toHaveCount(3)
  expect(await calls(page, 'leave')).toHaveLength(0)
  await back()
  await expect.poll(() => calls(page, 'leave')).toHaveLength(1)
})

test('opens the message from a tapped notification', async ({ page }) => {
  await open(page, { openRequest: 10_001 })
  await expect(reader(page).getByText('Subject 1-1')).toBeVisible()
})

test('turns on real-time delivery on a phone', async ({ page }) => {
  await open(page, { mobile: true })
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByLabel('实时接收新邮件').check()
  await page.getByRole('button', { name: '打开电池优化设置' }).click()
  expect((await calls(page, 'save_preferences')).at(-1).preferences.realtime).toBe(true)
  expect(await calls(page, 'open_battery_settings')).toHaveLength(1)
  // 启动时一次，开启时一次。
  expect(await calls(page, 'request_notifications')).toHaveLength(2)
})

test('fits every reader button on a small phone', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 })
  await open(page, { mobile: true })
  await row(page, 'Subject 1-0').getByText('Subject 1-0').click()
  await expect(reader(page).locator('iframe')).toBeVisible()
  for (const button of await reader(page).getByRole('button').all()) {
    await expect(button).toBeInViewport({ ratio: 1 })
    await button.click({ trial: true })
  }
  // 各层容器都不能在屏幕边缘留下分隔线。
  for (const layer of [page.locator('main'), reader(page).locator('..')]) {
    await expect(layer).toHaveCSS('border-left-width', '0px')
  }
})

test('exports with a confirmed password and imports once with one sign-in hint', async ({ page }) => {
  await open(page, { errors: { import_data: 'export_password' } })
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByRole('tab', { name: '导入导出' }).click()
  const exporting = page.getByRole('form', { name: '导出' })
  await expect(exporting.getByText('导入后立即删除文件')).toBeVisible()

  await exporting.getByLabel('导出密码', { exact: true }).fill('long enough')
  await exporting.getByLabel('再次输入导出密码').fill('long enougH')
  await exporting.getByRole('button', { name: '导出到文件…' }).click()
  await expect(exporting.getByRole('alert')).toHaveText('两次输入的密码不一致')
  expect(await calls(page, 'export_data')).toEqual([])

  await exporting.getByLabel('再次输入导出密码').fill('long enough')
  await exporting.getByRole('checkbox', { name: /两步验证/ }).uncheck()
  await exporting.getByRole('button', { name: '导出到文件…' }).click()
  await expect(page.getByText('已导出，用完请立即删除该文件')).toBeVisible()
  expect(await calls(page, 'export_data')).toEqual([
    { password: 'long enough', options: { accounts: true, totp: false } },
  ])
  await expect(exporting.getByLabel('导出密码', { exact: true })).toHaveValue('')

  const importing = page.getByRole('form', { name: '导入' })
  await importing.getByRole('button', { name: '选择文件…' }).click()
  await expect(importing.getByText('mailaggregator-20261218.json')).toBeVisible()
  await importing.getByLabel('导出密码').fill('wrong one')
  await importing.getByRole('button', { name: '导入', exact: true }).click()
  await expect(page.getByText('导出密码不正确，或文件已损坏')).toBeVisible()
  // 密码错误后可以直接重试，不必重新选择文件。
  await importing.getByLabel('导出密码').fill('long enough')
  await importing.getByRole('button', { name: '导入', exact: true }).click()

  const result = page.getByRole('status')
  await expect(result).toContainText('已导入 2 个账号、3 个两步验证条目')
  await expect(result).toContainText('a1@example.com')
  await expect(result.locator('.notice')).toHaveCount(1)
  await expect(result.locator('.notice')).toContainText('建议在账号设置中重新登录：me@outlook.com')
  expect(await calls(page, 'import_data')).toEqual([
    { file: 'i1', password: 'wrong one' },
    { file: 'i1', password: 'long enough' },
  ])
  await expect(importing.getByLabel('导出密码')).toHaveCount(0)
})

const finishDownload = (page: Page) => page.evaluate(() => (window as any).downloaded())

test('offers a new version and installs it after downloading', async ({ page }) => {
  await open(page, { update: { notice: 'keychain' } })
  await page.getByRole('button', { name: '新版本 9.0.0' }).click()
  const dialog = page.getByRole('dialog', { name: '应用更新' })
  await expect(dialog).toContainText('可以更新到 9.0.0，当前为 0.0.0')
  await expect(dialog).toContainText('始终允许')
  expect(await calls(page, 'download_update')).toHaveLength(0)

  await dialog.getByRole('button', { name: '更新', exact: true }).click()
  await emit(page, 'update-progress', { received: 1024 * 1024, total: 4 * 1024 * 1024 })
  await expect(dialog.getByRole('progressbar')).toHaveJSProperty('value', 0.25)
  expect(await calls(page, 'install_update')).toHaveLength(0)
  await finishDownload(page)
  await expect.poll(() => calls(page, 'install_update')).toHaveLength(1)
})

test('never restarts while the user is writing', async ({ page }) => {
  await open(page, { update: {} })
  await page.getByRole('button', { name: '新版本 9.0.0' }).click()
  await page.getByRole('button', { name: '更新', exact: true }).click()
  await page.getByRole('button', { name: '关闭' }).click()
  await page.getByRole('button', { name: '写信' }).first().click()
  await finishDownload(page)
  await expect(page.getByRole('button', { name: '安装更新', includeHidden: true })).toBeAttached()
  expect(await calls(page, 'install_update')).toHaveLength(0)

  await page.getByRole('dialog').getByRole('button', { name: '关闭' }).click()
  await page.getByRole('button', { name: '安装更新' }).click()
  await page.getByRole('button', { name: '安装并重启' }).click()
  await expect.poll(() => calls(page, 'install_update')).toHaveLength(1)
  expect(await calls(page, 'download_update')).toHaveLength(1)
})

test('hides a skipped version until the user checks again', async ({ page }) => {
  await open(page, { update: {} })
  await page.getByRole('button', { name: '新版本 9.0.0' }).click()
  await page.getByRole('button', { name: '跳过此版本' }).click()
  await expect(page.getByRole('button', { name: '新版本 9.0.0' })).toHaveCount(0)
  const [saved] = await calls(page, 'save_preferences')
  expect(saved.preferences.skippedVersion).toBe('9.0.0')

  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByRole('button', { name: '检查更新' }).click()
  await expect(page.getByRole('dialog', { name: '应用更新' })).toBeVisible()
})

test('checks only on request when automatic checks are off', async ({ page }) => {
  await open(page, { checkUpdates: false, update: { installable: false } })
  await expect(page.getByText('Subject 1-0')).toBeVisible()
  expect(await calls(page, 'check_update')).toHaveLength(0)
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByRole('button', { name: '检查更新' }).click()
  const dialog = page.getByRole('dialog', { name: '应用更新' })
  await expect(dialog).toContainText('不支持自动更新')
  await expect(dialog.getByRole('button', { name: '更新', exact: true })).toHaveCount(0)
  await dialog.getByRole('button', { name: '打开发布页' }).click()
  expect(await calls(page, 'open_release_page')).toHaveLength(1)
})

test('stays quiet when an automatic check fails but explains a manual one', async ({ page }) => {
  await open(page, { errors: { check_update: 'update_network' } })
  await expect(page.getByText('Subject 1-0')).toBeVisible()
  await expect.poll(() => calls(page, 'check_update')).toHaveLength(1)
  await expect(page.getByText('无法连接 GitHub')).toHaveCount(0)

  await open(page, { checkUpdates: false, errors: { check_update: 'update_network' } })
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByRole('button', { name: '检查更新' }).click()
  await expect(page.getByText('无法连接 GitHub')).toBeVisible()
  await expect(page.getByText('已是最新版本')).toHaveCount(0)
  await page.getByRole('button', { name: '检查更新' }).click()
  await expect(page.getByText('已是最新版本')).toBeVisible()
})

test('asks for the install permission on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await open(page, { mobile: true, update: {}, errors: { download_update: 'update_permission' } })
  await page.getByRole('button', { name: /文件夹.*新版本 9\.0\.0/ }).click()
  await page.getByRole('button', { name: '新版本 9.0.0' }).click()
  await page.getByRole('button', { name: '更新', exact: true }).click()
  await page.getByRole('button', { name: '打开设置' }).click()
  await expect.poll(() => calls(page, 'open_install_settings')).toHaveLength(1)
  // 授权后回来再点一次。
  await page.getByRole('button', { name: '更新', exact: true }).click()
  await expect.poll(() => calls(page, 'download_update')).toHaveLength(2)
  await finishDownload(page)
  await expect.poll(() => calls(page, 'install_update')).toHaveLength(1)
})

test('can retry after denying access to the keystore', async ({ page }) => {
  await open(page, { vault: 'unavailable' })
  await page.getByRole('button', { name: '重试' }).click()
  await expect.poll(() => calls(page, 'unlock')).toHaveLength(1)
})

test('a late check never replaces a message being written', async ({ page }) => {
  await open(page, { checkUpdates: false, update: {} })
  await page.evaluate(() => {
    ;(window as any).nextUpdate = new Promise((resolve) => ((window as any).found = resolve))
  })
  await page.getByRole('button', { name: '设置', exact: true }).click()
  await page.getByRole('button', { name: '检查更新' }).click()
  await page.getByRole('dialog').getByRole('button', { name: '关闭' }).click()
  await page.getByRole('button', { name: '写信' }).first().click()
  await page.getByLabel('主题').fill('draft')
  await page.evaluate(() => (window as any).found({ version: '9.0.0', installable: true, notice: null }))
  await expect(page.getByText('新版本 9.0.0').first()).toBeAttached()
  await expect(page.getByLabel('主题')).toHaveValue('draft')
})

test('a downloaded update stays reachable and gives way to a newer one', async ({ page }) => {
  await open(page, { skippedVersion: '9.0.0', update: {} })
  const check = async () => {
    await page.getByRole('button', { name: '设置', exact: true }).click()
    await page.getByRole('button', { name: '检查更新' }).click()
  }
  const close = () => page.getByRole('dialog').getByRole('button', { name: '关闭' }).click()
  await check()
  await page.getByRole('button', { name: '更新', exact: true }).click()
  await close()
  await finishDownload(page)
  await expect(page.getByRole('button', { name: '安装更新' })).toBeVisible()

  // 再次检查到同一版本时不必重新下载。
  await check()
  await expect(page.getByRole('button', { name: '安装并重启' })).toBeVisible()
  await close()

  await page.evaluate(() => {
    ;(window as any).nextUpdate = { version: '9.1.0', installable: true, notice: null }
  })
  await check()
  await expect(page.getByRole('dialog')).toContainText('可以更新到 9.1.0')
  await expect(page.getByRole('button', { name: '更新', exact: true })).toBeEnabled()
})

test('keeps every account in view until its folders are opened', async ({ page }) => {
  await open(page, { accounts: 8 })
  const nav = page.getByRole('navigation')
  await expect(nav.getByRole('button', { name: 'Work' })).toHaveCount(0)
  await expect(nav.getByText('me8@example.com')).toBeInViewport()
  // 收起时在账号上显示未读数，展开后由收件箱显示。
  const second = nav.locator('section').nth(1)
  await expect(second.locator('.count')).toHaveText('3')
  await expand(page, 2)
  await expect(second.getByRole('button', { name: /^收件箱/ })).toContainText('3')
  await expect(second.locator('.account .count')).toHaveCount(0)
  await expect(nav.getByRole('button', { name: 'Work' })).toHaveCount(1)
  await second.getByRole('button', { name: /^收起文件夹/ }).click()
  await expect(nav.getByRole('button', { name: 'Work' })).toHaveCount(0)
})

test('signs in to the proxy when adding an account', async ({ page }) => {
  const server = { host: 'mail.corp.example', port: 993, security: 'tls' }
  await open(page, {
    accounts: 0,
    discovery: { imap: server, smtp: server, user: 'me', needsConfirmation: false, oauth: null, password: true },
  })
  await page.getByRole('navigation').getByRole('button', { name: '添加账号' }).click()
  await page.getByLabel('邮箱地址').fill('me@corp.example')
  await page.getByLabel('使用 SOCKS5 代理').check()
  const next = page.getByRole('button', { name: '继续' })
  await expect(next).toBeEnabled()
  // 只填一半时不能继续。
  await page.getByLabel('代理用户名').fill(' user ')
  await expect(next).toBeDisabled()
  await page.getByLabel('代理密码').fill('p@ss ')
  await next.click()
  const proxy = { host: '127.0.0.1', port: 1080, username: 'user', password: 'p@ss ' }
  await expect.poll(() => calls(page, 'discover')).toHaveLength(1)
  expect((await calls(page, 'discover'))[0].proxy).toEqual(proxy)
  await page.getByLabel('密码或授权码').fill('secret')
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect.poll(() => calls(page, 'add_with_password')).toHaveLength(1)
  expect((await calls(page, 'add_with_password'))[0].settings.proxy).toEqual(proxy)
})

test('keeps, replaces and removes a saved proxy login', async ({ page }) => {
  const edit = async () => {
    await open(page, { proxy: { host: 'proxy.example', port: 1080, username: 'user' } })
    await page.getByRole('button', { name: '账号设置 me1@example.com' }).click()
    await page.getByText('服务器设置').click()
  }
  const saved = async () => {
    await page.getByRole('button', { name: '保存' }).click()
    await expect.poll(() => calls(page, 'update_account')).toHaveLength(1)
    return (await calls(page, 'update_account'))[0].settings.proxy
  }
  const password = page.getByLabel('代理密码')
  await edit()
  await expect(password).toHaveValue('')
  await expect(password).toHaveAttribute('placeholder', '已保存，可留空')
  expect(await saved()).toEqual({ host: 'proxy.example', port: 1080, username: 'user' })

  await edit()
  await password.fill('new')
  expect(await saved()).toEqual({ host: 'proxy.example', port: 1080, username: 'user', password: 'new' })

  await edit()
  await page.getByLabel('代理用户名').fill('')
  expect(await saved()).toEqual({ host: 'proxy.example', port: 1080, username: null })
})

test('asks for a lost proxy password instead of calling it saved', async ({ page }) => {
  await open(page, { proxy: { host: 'proxy.example', port: 1080, username: 'user' } })
  await emit(page, 'engine', {
    kind: 'accountState',
    accountId: 1,
    state: { kind: 'needsLogin', code: 'proxy_password', message: '' },
  })
  await page.getByRole('button', { name: '账号设置 me1@example.com' }).click()
  const password = page.getByLabel('代理密码')
  await expect(password).toBeVisible()
  await expect(password).toHaveAttribute('placeholder', '')
  const save = page.getByRole('button', { name: '保存' })
  await expect(save).toBeDisabled()
  await password.fill('again')
  await expect(save).toBeEnabled()
})

test('forgets a refused proxy login once the user moves on', async ({ page }) => {
  await open(page, { accounts: 0, errors: { discover: 'proxy_auth' } })
  await page.getByRole('navigation').getByRole('button', { name: '添加账号' }).click()
  await page.getByLabel('邮箱地址').fill('me@corp.example')
  await page.getByRole('button', { name: '继续' }).click()
  await expect(page.getByText('代理拒绝了登录')).toBeVisible()
  await page.getByRole('button', { name: '手动配置' }).click()
  await expect(page.getByLabel('密码或授权码')).toBeVisible()
  await expect(page.getByText('代理拒绝了登录')).toHaveCount(0)
})
