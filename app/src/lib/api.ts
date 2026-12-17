import { invoke } from '@tauri-apps/api/core'

export type VaultStatus =
  | 'unlocked'
  | 'locked'
  | 'unavailable'
  | 'passphrase_required'
  | 'key_lost'

export interface Status {
  vault: VaultStatus
  selfTest: boolean
}

export interface SelfTestPage {
  url: string
  linkUrl: string
}

export const api = {
  status: () => invoke<Status>('status'),
  selfTestPage: () => invoke<SelfTestPage>('self_test_page'),
  selfTestFinish: (error: string | null) => invoke<void>('self_test_finish', { error }),
}
