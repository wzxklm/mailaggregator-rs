<script lang="ts">
  import { onDestroy } from 'svelte'
  import { api, type Account, type AccountSettings, type OauthOption, type Proxy } from './api'
  import { app } from './app.svelte'
  import BrowserWait from './BrowserWait.svelte'
  import FailureText from './FailureText.svelte'
  import { failure, t, type Failure } from './locale.svelte'
  import Modal from './Modal.svelte'
  import ProxyFields, { proxyReady, tidyProxy } from './ProxyFields.svelte'
  import ServerFields, { emptySettings, isReady, tidy } from './ServerFields.svelte'

  let step: 'email' | 'login' = $state('email')
  let email = $state('')
  let proxy: Proxy | null = $state(null)
  let settings: AccountSettings = $state(emptySettings())
  let oauth: OauthOption | null = $state(null)
  let allowsPassword = $state(true)
  let password = $state('')
  let manual = $state(false)
  let notFound = $state(false)
  let needsConfirmation = $state(false)
  let confirmed = $state(false)
  let plainAccepted = $state(false)
  let busy: 'search' | 'password' | 'browser' | undefined = $state()
  let error: Failure | undefined = $state()

  const validEmail = $derived(/^\S+@[^\s@]+$/.test(email.trim()))
  const canSearch = $derived(validEmail && proxyReady(proxy, false))
  const ready = $derived(
    isReady(settings, plainAccepted) && (!needsConfirmation || confirmed) && busy === undefined,
  )

  onDestroy(() => {
    if (busy === 'browser') void api.cancelAuthorization()
  })

  function enter(found: boolean) {
    notFound = !found
    manual = !found
    step = 'login'
  }

  async function search(event: Event) {
    event.preventDefault()
    if (!canSearch || busy) return
    busy = 'search'
    error = undefined
    settings = { ...emptySettings(email.trim()), proxy }
    try {
      const found = await api.discover(email.trim(), tidyProxy(proxy))
      oauth = found?.oauth ?? null
      allowsPassword = found?.password ?? true
      needsConfirmation = found?.needsConfirmation ?? false
      confirmed = false
      if (found) {
        settings.user = found.user
        settings.imap = found.imap
        if (found.smtp) settings.smtp = found.smtp
      }
      enter(found !== null && found.smtp !== null)
    } catch (reason) {
      error = failure(reason)
    }
    busy = undefined
  }

  function skip() {
    error = undefined
    settings = { ...emptySettings(email.trim()), proxy }
    oauth = null
    allowsPassword = true
    needsConfirmation = false
    enter(true)
    manual = true
  }

  /** 手动填写服务器后，重新判断能否用浏览器登录。 */
  async function serversChanged() {
    const found = await api.oauthOption(settings.imap.host.trim()).catch(() => null)
    oauth = found
    if (!found) allowsPassword = true
  }

  async function add(kind: 'password' | 'browser', run: () => Promise<Account>) {
    busy = kind
    error = undefined
    app.browserUrl = ''
    try {
      const account = await run()
      password = ''
      app.dialog = undefined
      // 收信已经可用，发信是否正常单独提醒。
      api.checkSmtp(account.id).catch((reason: unknown) => {
        app.notify(t('account.smtpFailed'), 'error', failure(reason).detail)
      })
    } catch (reason) {
      const problem = failure(reason)
      if (problem.code !== 'cancelled') error = problem
    }
    busy = undefined
  }

  function withPassword(event: Event) {
    event.preventDefault()
    if (!ready || !password) return
    void add('password', () => api.addWithPassword(email.trim(), tidy(settings), password))
  }

  function withBrowser() {
    if (!oauth) return
    const auth = { kind: 'oauth' as const, provider: oauth.id }
    void add('browser', () => api.addWithOauth(email.trim(), { ...tidy(settings), auth }))
  }
</script>

<Modal title={t('account.add')} onclose={() => (app.dialog = undefined)}>
  {#if step === 'email'}
    <form class="stack" onsubmit={search}>
      <label class="field">
        <span>{t('account.email')}</span>
        <!-- svelte-ignore a11y_autofocus -->
        <input type="email" bind:value={email} autofocus autocomplete="email" autocapitalize="off" spellcheck="false" />
      </label>
      <ProxyFields bind:proxy />
      {#if error}<FailureText value={error} />{/if}
      <div class="row end">
        <button type="button" disabled={!canSearch || busy !== undefined} onclick={skip}>{t('account.manual')}</button>
        <button class="primary" disabled={!canSearch || busy !== undefined}>
          {busy ? t('account.searching') : t('common.continue')}
        </button>
      </div>
    </form>
  {:else if busy === 'browser'}
    <BrowserWait />
  {:else}
    <form class="stack" onsubmit={withPassword}>
      <p class="row">
        <strong class="grow ellipsis">{email}</strong>
        <button type="button" class="link" onclick={() => (step = 'email')}>{t('common.edit')}</button>
      </p>
      {#if notFound}<p class="notice">{t('account.notFound')}</p>{/if}

      {#if needsConfirmation}
        <div class="notice stack">
          <p>{t('account.confirmServers')}</p>
          <p><strong>{settings.imap.host}:{settings.imap.port}</strong><br /><strong>{settings.smtp.host}:{settings.smtp.port}</strong></p>
          <label class="check">
            <input type="checkbox" bind:checked={confirmed} />
            <span>{t('account.confirmServers.ok')}</span>
          </label>
        </div>
      {/if}

      {#if manual}
        <div class="stack" onchange={serversChanged}>
          <ServerFields bind:settings bind:plainAccepted />
        </div>
      {:else}
        <p class="small muted">
          {settings.imap.host} · {settings.smtp.host}
          <button type="button" class="link" onclick={() => (manual = true)}>{t('account.servers')}</button>
        </p>
      {/if}

      <label class="field">
        <span>{t('account.displayName')}</span>
        <input bind:value={settings.displayName} placeholder={t('account.displayName.hint')} autocomplete="name" />
      </label>

      {#if oauth}
        <button type="button" class="primary" disabled={!ready} onclick={withBrowser}>
          {t('account.browser', { name: oauth.name })}
        </button>
      {/if}
      {#if allowsPassword}
        {#if oauth}<p class="or small muted">{t('account.or')}</p>{/if}
        <label class="field">
          <span>{t('account.password')}</span>
          <input type="password" bind:value={password} autocomplete="off" />
        </label>
        <p class="small muted">{t('account.password.hint')}</p>
        <button class:primary={!oauth} disabled={!ready || !password}>
          {busy === 'password' ? t('account.signingIn') : t('account.signIn')}
        </button>
      {/if}
      {#if error}<FailureText value={error} />{/if}
    </form>
  {/if}
</Modal>

<style>
  .or {
    text-align: center;
  }
</style>
