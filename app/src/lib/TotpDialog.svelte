<script lang="ts">
  import Copy from '@lucide/svelte/icons/copy'
  import Pencil from '@lucide/svelte/icons/pencil'
  import Trash2 from '@lucide/svelte/icons/trash-2'
  import { onMount } from 'svelte'
  import { api, type TotpCode, type TotpConfig } from './api'
  import { app } from './app.svelte'
  import FailureText from './FailureText.svelte'
  import { failure, t, type Failure } from './locale.svelte'
  import Modal from './Modal.svelte'

  let codes: TotpCode[] = $state([])
  let loaded = $state(false)
  let now = $state(Date.now())
  let editing: { id: number | null; config: TotpConfig } | undefined = $state()
  let mode: 'uri' | 'manual' = $state('uri')
  let uri = $state('')
  let secret = $state('')
  let error: Failure | undefined = $state()
  let loading = false

  const name = (config: TotpConfig) => [config.issuer, config.label].filter(Boolean).join(' · ')
  const grouped = (code: string) => {
    const half = Math.ceil(code.length / 2)
    return `${code.slice(0, half)} ${code.slice(half)}`
  }
  const seconds = (entry: TotpCode) => Math.max(0, Math.ceil((entry.expiresAt - now) / 1000))

  async function load() {
    if (loading) return
    loading = true
    await app.act(async () => {
      codes = await api.totpCodes()
      loaded = true
    })
    loading = false
  }

  onMount(() => {
    void load()
    const timer = setInterval(() => {
      now = Date.now()
      if (codes.some((entry) => entry.expiresAt <= now)) void load()
    }, 500)
    return () => clearInterval(timer)
  })

  function edit(entry?: TotpCode) {
    const { id = null, issuer = '', label = '', algorithm = 'SHA1', digits = 6, period = 30 } = entry ?? {}
    editing = { id, config: { issuer, label, algorithm, digits, period } }
    mode = entry ? 'manual' : 'uri'
    uri = ''
    secret = ''
    error = undefined
  }

  async function save(event: Event) {
    event.preventDefault()
    if (!editing) return
    const { id, config } = $state.snapshot(editing) as NonNullable<typeof editing>
    error = undefined
    try {
      if (id !== null) await api.updateTotp(id, config, secret.trim() || null)
      else if (mode === 'uri') await api.importTotp(uri)
      else await api.addTotp(config, secret)
      editing = undefined
      uri = secret = ''
      await load()
    } catch (reason) {
      error = failure(reason)
    }
  }

  async function copy(entry: TotpCode) {
    const { code } = entry
    if (code && (await app.act(() => api.copySecret(code)))) app.notify(t('totp.copied'))
  }

  async function remove(entry: TotpCode) {
    if (!(await app.ask(t('totp.delete.confirm', { name: name(entry) }), t('common.delete')))) return
    if (await app.act(() => api.deleteTotp(entry.id))) await load()
  }
</script>

<Modal
  title={editing ? t(editing.id === null ? 'totp.add' : 'totp.edit') : t('nav.totp')}
  onclose={() => (editing ? (editing = undefined) : (app.dialog = undefined))}
>
  {#if editing}
    <form class="stack" onsubmit={save}>
      {#if editing.id === null}
        <div class="row">
          <button type="button" aria-pressed={mode === 'uri'} onclick={() => (mode = 'uri')}>{t('totp.import')}</button>
          <button type="button" aria-pressed={mode === 'manual'} onclick={() => (mode = 'manual')}>{t('totp.manual')}</button>
        </div>
      {/if}
      {#if mode === 'uri'}
        <label class="field">
          <span>{t('totp.uri')}</span>
          <textarea rows="3" bind:value={uri} placeholder="otpauth://totp/…" autocomplete="off" autocapitalize="off" spellcheck="false"></textarea>
        </label>
      {:else}
        <label class="field">
          <span>{t('totp.issuer')}</span>
          <input bind:value={editing.config.issuer} autocomplete="off" />
        </label>
        <label class="field">
          <span>{t('totp.label')}</span>
          <input bind:value={editing.config.label} autocomplete="off" autocapitalize="off" spellcheck="false" />
        </label>
        <label class="field">
          <span>{t('totp.secret')}</span>
          <input type="password" bind:value={secret} placeholder={editing.id === null ? '' : t('totp.secret.kept')} autocomplete="off" />
        </label>
        <div class="options">
          <label class="field">
            <span>{t('totp.algorithm')}</span>
            <select bind:value={editing.config.algorithm}>
              <option>SHA1</option>
              <option>SHA256</option>
              <option>SHA512</option>
            </select>
          </label>
          <label class="field">
            <span>{t('totp.digits')}</span>
            <select bind:value={editing.config.digits}>
              {#each [6, 7, 8] as digits (digits)}<option value={digits}>{digits}</option>{/each}
            </select>
          </label>
          <label class="field">
            <span>{t('totp.period')}</span>
            <input type="number" min="1" max="3600" required bind:value={editing.config.period} />
          </label>
        </div>
      {/if}
      {#if error}<FailureText value={error} />{/if}
      <div class="row end">
        <button type="button" onclick={() => (editing = undefined)}>{t('common.cancel')}</button>
        <button class="primary" disabled={editing.id === null && !(mode === 'uri' ? uri : secret).trim()}>{t('common.save')}</button>
      </div>
    </form>
  {:else}
    <div class="stack">
      {#if loaded && codes.length === 0}<p class="muted">{t('totp.empty')}</p>{/if}
      {#if codes.length}
        <ul>
          {#each codes as entry (entry.id)}
            <li>
              <div class="grow">
                <div class="ellipsis small muted">{name(entry)}</div>
                {#if entry.code}
                  <div class="code">{grouped(entry.code)}</div>
                  <progress max={entry.period} value={seconds(entry)} aria-label={t('totp.remaining', { seconds: seconds(entry) })}></progress>
                {:else}
                  <div class="error">{t('totp.unreadable')}</div>
                {/if}
              </div>
              <button type="button" class="icon" title={t('totp.copy')} aria-label="{t('totp.copy')} {name(entry)}" disabled={!entry.code} onclick={() => copy(entry)}><Copy size={16} /></button>
              <button type="button" class="icon" title={t('common.edit')} aria-label="{t('common.edit')} {name(entry)}" onclick={() => edit(entry)}><Pencil size={16} /></button>
              <button type="button" class="icon" title={t('common.delete')} aria-label="{t('common.delete')} {name(entry)}" onclick={() => remove(entry)}><Trash2 size={16} /></button>
            </li>
          {/each}
        </ul>
      {/if}
      <button type="button" onclick={() => edit()}>{t('totp.add')}</button>
    </div>
  {/if}
</Modal>

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 10px 0;
    border-bottom: 1px solid var(--border);
  }

  .code {
    font-size: 24px;
    font-variant-numeric: tabular-nums;
    letter-spacing: 1px;
    user-select: all;
    -webkit-user-select: all;
  }

  progress {
    display: block;
    width: 120px;
    height: 4px;
    accent-color: var(--accent);
  }

  .options {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
  }

  button[aria-pressed='true'] {
    border-color: var(--accent);
    background: var(--selected);
  }
</style>
