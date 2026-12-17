<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import { api, type AiSettings, type Preferences } from './api'
  import { app } from './app.svelte'
  import type { Locale } from './i18n'
  import { t } from './locale.svelte'
  import Modal from './Modal.svelte'

  let { tab: first }: { tab: 'general' | 'ai' } = $props()

  let tab = $state(untrack(() => first))
  let ai: AiSettings | undefined = $state()
  let hasKey = $state(false)
  let key = $state('')
  let clearKey = $state(false)

  const preferences = $derived(app.status?.preferences)

  onMount(() =>
    app.act(async () => {
      const { hasKey: saved, ...settings } = await api.aiSettings()
      ai = settings
      hasKey = saved
    }),
  )

  const toggle = (name: keyof Omit<Preferences, 'language'>) => (event: Event) =>
    app.savePreferences({ [name]: (event.currentTarget as HTMLInputElement).checked })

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
      <div class="row">
        <span class="grow small muted">{t('settings.version', { version: app.status?.version ?? '' })}</span>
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
</style>
