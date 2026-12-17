import { detectLocale, hasMessage, translate, type Locale, type MessageKey } from './i18n'

let locale: Locale = $state(detectLocale(navigator.languages))

export function currentLocale(): Locale {
  return locale
}

export function applyLanguage(language: Locale | null): Locale {
  locale = language ?? detectLocale(navigator.languages)
  document.documentElement.lang = locale === 'zh' ? 'zh-CN' : 'en'
  return locale
}

export function t(key: MessageKey, values?: Record<string, string | number>): string {
  return translate(locale, key, values)
}

export interface Failure {
  code: string
  text: string
  detail: string
}

/** 把命令返回的错误转换为当前语言的说明。 */
export function failure(error: unknown): Failure {
  const { code, message } = (
    typeof error === 'object' && error !== null ? error : { message: String(error) }
  ) as { code?: string; message?: string }
  const key = `error.${code}`
  return {
    code: code ?? 'unknown',
    text: hasMessage(key) ? t(key) : t('error.unknown'),
    detail: message ?? '',
  }
}
