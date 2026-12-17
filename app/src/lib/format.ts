import type { Contact, Folder } from './api'
import type { Locale } from './i18n'

const tag = (locale: Locale) => (locale === 'zh' ? 'zh-CN' : 'en')

/** 列表中的日期：当天显示时间，今年显示月日，更早的显示完整日期。 */
export function shortDate(time: number, locale: Locale, now = new Date()): string {
  const date = new Date(time)
  const options: Intl.DateTimeFormatOptions =
    date.toDateString() === now.toDateString()
      ? { hour: '2-digit', minute: '2-digit', hour12: false }
      : date.getFullYear() === now.getFullYear()
        ? { month: 'short', day: 'numeric' }
        : { year: 'numeric', month: 'numeric', day: 'numeric' }
  return new Intl.DateTimeFormat(tag(locale), options).format(date)
}

export function fullDate(time: number, locale: Locale): string {
  return new Intl.DateTimeFormat(tag(locale), {
    dateStyle: 'full',
    timeStyle: 'short',
    hour12: false,
  }).format(new Date(time))
}

export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

export function contactName(contact: Contact): string {
  return contact.name || contact.address
}

export interface Mailto {
  to: string
  cc: string
  bcc: string
  subject: string
  body: string
}

/** 解析 `mailto:` 链接。其中的 `+` 是普通字符，不能当作空格。 */
export function parseMailto(link: string): Mailto {
  const result: Mailto = { to: '', cc: '', bcc: '', subject: '', body: '' }
  const [address = '', query = ''] = link.replace(/^mailto:/i, '').split(/\?(.*)/s)
  const append = (key: 'to' | 'cc' | 'bcc', value: string) => {
    if (value) result[key] = result[key] ? `${result[key]}, ${value}` : value
  }
  append('to', decode(address))
  for (const pair of query.split('&')) {
    const [name = '', value = ''] = pair.split(/=(.*)/s)
    const key = name.toLowerCase()
    if (key === 'to' || key === 'cc' || key === 'bcc') append(key, decode(value))
    else if (key === 'subject' || key === 'body') result[key] = decode(value)
  }
  return result
}

function decode(text: string): string {
  try {
    return decodeURIComponent(text)
  } catch {
    return text
  }
}

const ROLE_ORDER = ['inbox', 'flagged', 'drafts', 'sent', 'archive', 'all', 'junk', 'trash']

/** 常用文件夹在前，其余保持服务器给出的顺序。 */
export function sortFolders(folders: Folder[]): Folder[] {
  const rank = (folder: Folder) =>
    folder.role ? ROLE_ORDER.indexOf(folder.role) : ROLE_ORDER.length
  return [...folders].sort((a, b) => rank(a) - rank(b))
}
