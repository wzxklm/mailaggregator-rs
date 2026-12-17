import { expect, test } from 'vitest'
import type { Folder } from './api'
import { fileSize, parseMailto, shortDate, sortFolders } from './format'

test('parses mailto links', () => {
  expect(parseMailto('mailto:a+b@x.com?subject=Hi%20there&body=1%2B1%3D2&cc=c@x.com')).toEqual({
    to: 'a+b@x.com',
    cc: 'c@x.com',
    bcc: '',
    subject: 'Hi there',
    body: '1+1=2',
  })
  expect(parseMailto('MAILTO:?to=a@x.com&to=b@x.com').to).toBe('a@x.com, b@x.com')
  expect(parseMailto('mailto:a@x.com?subject=100%').subject).toBe('100%')
  // 链接不能悄悄附带文件或其他邮件头。
  expect(parseMailto('mailto:a@x.com?attach=/etc/passwd')).toEqual(parseMailto('mailto:a@x.com'))
})

test('shows dates relative to today', () => {
  const now = new Date(2026, 5, 10, 12)
  const at = (...parts: [number, number, number, number, number]) => new Date(...parts).getTime()
  expect(shortDate(at(2026, 5, 10, 9, 5), 'zh', now)).toBe('09:05')
  expect(shortDate(at(2026, 2, 1, 9, 5), 'en', now)).toBe('Mar 1')
  expect(shortDate(at(2025, 2, 1, 9, 5), 'zh', now)).toBe('2025/3/1')
})

test('formats file sizes', () => {
  expect([512, 2048, 5 * 1024 * 1024].map(fileSize)).toEqual(['512 B', '2 KB', '5.0 MB'])
})

test('puts well-known folders first', () => {
  const folder = (name: string, role: Folder['role']) => ({ name, role }) as Folder
  const sorted = sortFolders([
    folder('b', null),
    folder('Trash', 'trash'),
    folder('a', null),
    folder('INBOX', 'inbox'),
  ])
  expect(sorted.map((f) => f.name)).toEqual(['INBOX', 'Trash', 'b', 'a'])
})
