import { expect, test } from 'vitest'
import engineErrors from '../../../crates/engine/src/error.rs?raw'
import commands from '../../src-tauri/src/commands.rs?raw'
import { detectLocale, hasMessage, translate } from './i18n'

test('detects the system language', () => {
  expect(detectLocale(['zh-TW', 'en'])).toBe('zh')
  expect(detectLocale(['en-US', 'zh-CN'])).toBe('en')
  expect(detectLocale([])).toBe('en')
})

test('fills placeholders and leaves unknown ones visible', () => {
  expect(translate('en', 'app.failed', { reason: 'x {y}' })).toBe('Could not start: x {y}')
  expect(translate('zh', 'app.failed')).toBe('启动失败：{reason}')
})

test('every error code from the Rust side has a translation', () => {
  const body = engineErrors.slice(
    engineErrors.indexOf('pub fn code('),
    engineErrors.indexOf('pub fn requires_login('),
  )
  const codes = [
    ...[...body.matchAll(/"([a-z_]+)"/g)].map((match) => match[1]),
    ...[...commands.matchAll(/CommandError::new\("([a-z_]+)"/g)].map((match) => match[1]),
  ]
  expect(codes.length).toBeGreaterThan(40)
  expect(codes.filter((code) => !hasMessage(`error.${code}`))).toEqual([])
})
