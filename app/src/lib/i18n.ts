const zh = {
  'app.title': 'MailAggregator',
  'app.empty': '尚未添加账号',
  'vault.unlocked': '凭据保护：已启用',
  'vault.locked': '系统密钥库已锁定，请解锁后重试',
  'vault.unavailable': '没有可用的系统密钥库',
  'vault.passphrase_required': '需要输入主密码',
  'vault.key_lost': '主密钥已丢失，需要重新登录账号',
  'app.failed': '启动失败：{reason}',
}

export type MessageKey = keyof typeof zh
export type Locale = 'zh' | 'en'

const en: Record<MessageKey, string> = {
  'app.title': 'MailAggregator',
  'app.empty': 'No accounts yet',
  'vault.unlocked': 'Credential protection is on',
  'vault.locked': 'The system keystore is locked. Unlock it and try again',
  'vault.unavailable': 'No system keystore is available',
  'vault.passphrase_required': 'Enter your master password',
  'vault.key_lost': 'The master key is missing. Sign in to your accounts again',
  'app.failed': 'Could not start: {reason}',
}

const tables: Record<Locale, Record<MessageKey, string>> = { zh, en }

export function detectLocale(languages: readonly string[]): Locale {
  return languages[0]?.toLowerCase().startsWith('zh') ? 'zh' : 'en'
}

export function translate(
  locale: Locale,
  key: MessageKey,
  values: Record<string, string | number> = {},
): string {
  return tables[locale][key].replace(/\{(\w+)\}/g, (whole, name: string) =>
    name in values ? String(values[name]) : whole,
  )
}
