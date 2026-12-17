import { expect, test } from 'vitest'
import { detectLocale, translate } from './i18n'

test('detects the system language', () => {
  expect(detectLocale(['zh-TW', 'en'])).toBe('zh')
  expect(detectLocale(['en-US', 'zh-CN'])).toBe('en')
  expect(detectLocale([])).toBe('en')
})

test('fills placeholders and leaves unknown ones visible', () => {
  expect(translate('en', 'app.failed', { reason: 'x {y}' })).toBe('Could not start: x {y}')
  expect(translate('zh', 'app.failed')).toBe('启动失败：{reason}')
})
