<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte'
  import {
    api,
    MIN_EXPORT_PASSWORD,
    type AiSettings,
    type ImportReport,
    type PickedFile,
    type Preferences,
  } from './api'
  import { app } from './app.svelte'
  import type { Locale } from './i18n'
  import { t } from './locale.svelte'
  import Modal from './Modal.svelte'

  let { tab: first }: { tab: 'general' | 'ai' | 'transfer' } = $props()

  let tab = $state(untrack(() => first))
  let open = true
  onDestroy(() => (open = false))
  let ai: AiSettings | undefined = $state()
  let hasKey = $state(false)
  let key = $state('')
  let clearKey = $state(false)

  const preferences = $derived(app.status?.preferences)

  // 导入导出。密码只留在本组件中，关闭对话框即丢弃。
  let exportAccounts = $state(true)
  let exportTotp = $state(true)
  let exportPassword = $state('')
  let exportConfirm = $state('')
  let exportError = $state('')
  let exporting = $state(false)
  let importFile: PickedFile | undefined = $state()
  let importPassword = $state('')
  let importing = $state(false)
  let report: ImportReport | undefined = $state()

  onMount(() =>
    app.act(async () => {
      const { hasKey: saved, ...settings } = await api.aiSettings()
      ai = settings
      hasKey = saved
    }),
  )

  const toggle = (name: keyof Omit<Preferences, 'language' | 'skippedVersion'>) => (event: Event) =>
    app.savePreferences({ [name]: (event.currentTarget as HTMLInputElement).checked })

  async function exportNow(event: Event) {
    event.preventDefault()
    exportError = ''
    if (!exportAccounts && !exportTotp) {
      exportError = t('transfer.export.nothing')
      return
    }
    if (exportPassword !== exportConfirm) {
      exportError = t('transfer.password.mismatch')
      return
    }
    exporting = true
    let saved = false
    const done = await app.act(async () => {
      saved = await api.exportData(exportPassword, { accounts: exportAccounts, totp: exportTotp })
    })
    exporting = false
    if (done && saved) {
      exportPassword = exportConfirm = ''
      app.notify(t('transfer.exported'))
    }
  }

  async function pickImport() {
    await app.act(async () => {
      const file = await api.pickImport()
      if (!file) return
      if (importFile) await api.dropFile(importFile.id)
      importFile = file
      report = undefined
    })
  }

  async function importNow(event: Event) {
    event.preventDefault()
    if (!importFile) return
    const file = importFile.id
    importing = true
    await app.act(async () => {
      report = await api.importData(file, importPassword)
      importFile = undefined
      importPassword = ''
    })
    importing = false
  }

  async function saveAi(event: Event) {
    event.preventDefault()
    if (!ai) return
    const settings = $state.snapshot(ai)
    const saved = await app.act(() => api.saveAiSettings(settings, clearKey ? '' : key.trim() || null))
    if (!saved) return
    app.notify(t('common.saved'))
    app.dialog = undefined
  }
</script>

<Modal title={t('nav.settings')} onclose={() => (app.dialog = undefined)}>
  <div class="tabs" role="tablist">
    <button type="button" role="tab" aria-selected={tab === 'general'} onclick={() => (tab = 'general')}>{t('settings.general')}</button>
    <button type="button" role="tab" aria-selected={tab === 'ai'} onclick={() => (tab = 'ai')}>{t('settings.ai')}</button>
    <button type="button" role="tab" aria-selected={tab === 'transfer'} onclick={() => (tab = 'transfer')}>{t('transfer.tab')}</button>
  </div>

  {#if tab === 'general' && preferences}
    <div class="stack" role="tabpanel">
      <label class="field">
        <span>{t('settings.language')}</span>
        <select
          value={preferences.language ?? ''}
          onchange={(event) =>
            app.savePreferences({ language: (event.currentTarget.value || null) as Locale | null })}
        >
          <option value="">{t('settings.language.system')}</option>
          <option value="zh">简体中文</option>
          <option value="en">English</option>
        </select>
      </label>
      <label class="check">
        <input type="checkbox" checked={preferences.notifications} onchange={toggle('notifications')} />
        <span>{t('settings.notifications')}</span>
      </label>
      {#if app.status?.mobile}
        <label class="check">
          <input type="checkbox" checked={preferences.realtime} onchange={toggle('realtime')} />
          <span>{t('settings.realtime')}<br /><span class="small muted">{t('settings.realtime.hint')}</span></span>
        </label>
        {#if preferences.realtime}
          <div class="stack">
            <p class="small muted">{t('settings.battery.hint')}</p>
            <div><button type="button" onclick={() => app.act(api.openBatterySettings)}>{t('settings.battery')}</button></div>
          </div>
        {/if}
      {:else}
        <label class="check">
          <input type="checkbox" checked={preferences.closeToTray} onchange={toggle('closeToTray')} />
          <span>{t('settings.closeToTray')}</span>
        </label>
      {/if}
      <label class="check">
        <input type="checkbox" checked={preferences.remoteImages} onchange={toggle('remoteImages')} />
        <span>{t('settings.remoteImages')}<br /><span class="small muted">{t('settings.remoteImages.hint')}</span></span>
      </label>
      <label class="check">
        <input type="checkbox" checked={preferences.verboseLog} onchange={toggle('verboseLog')} />
        <span>{t('settings.verboseLog')}<br /><span class="small muted">{t('settings.verboseLog.hint')}</span></span>
      </label>
      <label class="check">
        <input type="checkbox" checked={preferences.checkUpdates} onchange={toggle('checkUpdates')} />
        <span>{t('settings.checkUpdates')}<br /><span class="small muted">{t('settings.checkUpdates.hint')}</span></span>
      </label>
      <div class="row">
        <span class="grow small muted">{t('settings.version', { version: app.status?.version ?? '' })}</span>
        <button type="button" disabled={app.checkingUpdate} onclick={() => app.checkUpdate(() => open && tab === 'general')}>
          {app.checkingUpdate ? t('update.checking') : t('update.check')}
        </button>
        {#if !app.status?.mobile}
          <button type="button" onclick={() => app.act(api.openLogFolder)}>{t('settings.openLogs')}</button>
        {/if}
      </div>
    </div>
  {:else if tab === 'ai' && ai}
    <div role="tabpanel">
    <form class="stack" onsubmit={saveAi}>
      <p class="small muted">{t('settings.ai.hint')}</p>
      <label class="field">
        <span>{t('settings.ai.url')}</span>
        <input type="url" bind:value={ai.baseUrl} placeholder="https://api.openai.com/v1" autocomplete="off" spellcheck="false" />
      </label>
      <label class="field">
        <span>{t('settings.ai.model')}</span>
        <input bind:value={ai.model} autocomplete="off" autocapitalize="off" spellcheck="false" />
      </label>
      <label class="field">
        <span>{t('settings.ai.key')}</span>
        <input type="password" bind:value={key} disabled={clearKey} placeholder={hasKey ? t('settings.ai.key.kept') : ''} autocomplete="off" />
      </label>
      {#if hasKey}
        <label class="check">
          <input type="checkbox" bind:checked={clearKey} />
          <span>{t('settings.ai.key.clear')}</span>
        </label>
      {/if}
      <label class="field">
        <span>{t('settings.ai.language')}</span>
        <input bind:value={ai.language} list="ai-languages" />
      </label>
      <datalist id="ai-languages">
        <option value="简体中文"></option>
        <option value="English"></option>
        <option value="日本語"></option>
      </datalist>
      <label class="field">
        <span>{t('settings.ai.translatePrompt')}</span>
        <textarea rows="3" bind:value={ai.translatePrompt}></textarea>
      </label>
      <label class="field">
        <span>{t('settings.ai.summarizePrompt')}</span>
        <textarea rows="3" bind:value={ai.summarizePrompt}></textarea>
      </label>
      <p class="small muted">{t('settings.ai.prompt.hint')}</p>
      <div class="row end"><button class="primary">{t('common.save')}</button></div>
    </form>
    </div>
  {:else if tab === 'transfer'}
    <div class="stack" role="tabpanel">
      <form class="stack" onsubmit={exportNow} aria-labelledby="export-title">
        <h3 id="export-title">{t('transfer.export')}</h3>
        <p class="notice">{t('transfer.export.warning')}</p>
        <label class="check">
          <input type="checkbox" bind:checked={exportAccounts} />
          <span>{t('transfer.accounts')}</span>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={exportTotp} />
          <span>{t('transfer.totp')}</span>
        </label>
        <p class="small muted">{t('transfer.excluded')}</p>
        <label class="field">
          <span>{t('transfer.password')}</span>
          <input type="password" bind:value={exportPassword} minlength={MIN_EXPORT_PASSWORD} required autocomplete="new-password" aria-describedby="export-hint" />
        </label>
        <p id="export-hint" class="small muted hint">{t('transfer.password.hint', { min: MIN_EXPORT_PASSWORD })}</p>
        <label class="field">
          <span>{t('transfer.password.confirm')}</span>
          <input type="password" bind:value={exportConfirm} required autocomplete="new-password" />
        </label>
        {#if exportError}<p class="error" role="alert">{exportError}</p>{/if}
        <div class="row end"><button class="primary" disabled={exporting}>{t('transfer.export.button')}</button></div>
      </form>

      <form class="stack" onsubmit={importNow} aria-labelledby="import-title">
        <h3 id="import-title">{t('transfer.import')}</h3>
        <p class="small muted">{t('transfer.import.hint')}</p>
        <div class="row">
          <button type="button" onclick={pickImport}>{t('transfer.pick')}</button>
          <span class="grow ellipsis small" class:muted={!importFile}>{importFile?.name ?? t('transfer.noFile')}</span>
        </div>
        {#if importFile}
          <label class="field">
            <span>{t('transfer.password')}</span>
            <input type="password" bind:value={importPassword} required autocomplete="off" />
          </label>
          <div class="row end"><button class="primary" disabled={importing}>{t('transfer.import.button')}</button></div>
        {/if}
      </form>

      {#if report}
        <div class="stack" role="status">
          <p>{t('transfer.imported', { accounts: report.accountsAdded, totp: report.totpAdded })}</p>
          {#if report.accountsExisting.length}
            <p class="small muted">{t('transfer.existing', { list: report.accountsExisting.join(', ') })}</p>
          {/if}
          {#if report.totpExisting}
            <p class="small muted">{t('transfer.totpExisting', { count: report.totpExisting })}</p>
          {/if}
          {#if report.accountsUnsupported.length}
            <p class="small">{t('transfer.unsupported', { list: report.accountsUnsupported.join(', ') })}</p>
          {/if}
          {#if report.reloginAdvised.length}
            <p class="notice">{t('transfer.relogin.advised', { list: report.reloginAdvised.join(', ') })}</p>
          {/if}
          {#if report.reloginRequired.length}
            <p class="notice">{t('transfer.relogin.required', { list: report.reloginRequired.join(', ') })}</p>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</Modal>

<style>
  .tabs {
    display: flex;
    gap: 4px;
    margin: -8px 0 18px;
    border-bottom: 1px solid var(--border);
  }

  .tabs button {
    border: 0;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    background: none;
  }

  .tabs button[aria-selected='true'] {
    border-bottom-color: var(--accent);
  }

  h3 {
    font-size: inherit;
  }

  .hint {
    margin-top: -6px;
  }

  form + form {
    margin-top: 12px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
  }
</style>
