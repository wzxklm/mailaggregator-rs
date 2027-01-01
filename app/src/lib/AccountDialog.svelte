<script lang="ts">
  import { onDestroy, untrack } from 'svelte'
  import { api, type Account, type AccountSettings } from './api'
  import { app } from './app.svelte'
  import BrowserWait from './BrowserWait.svelte'
  import FailureText from './FailureText.svelte'
  import { failure, t, type Failure } from './locale.svelte'
  import Modal from './Modal.svelte'
  import ServerFields, { isReady, tidy } from './ServerFields.svelte'

  let { account }: { account: Account } = $props()

  const { id, email, ...current } = untrack(() => $state.snapshot(account)) as Account
  let settings: AccountSettings = $state(current)
  // 已经在用的明文连接，之前确认过。
  let plainAccepted = $state(true)
  let password = $state('')
  let busy: 'save' | 'password' | 'browser' | 'smtp' | undefined = $state()
  let error: Failure | undefined = $state()

  const live = $derived(app.states[id])
  const problem = $derived(live?.kind === 'needsLogin' || live?.kind === 'waiting' ? live.code : '')
  /** 重置密钥库后，代理的密码和其他登录信息一样需要重新填写。 */
  const proxySaved = $derived(!!current.proxy?.username && problem !== 'proxy_password')
  const proxyProblem = $derived(problem === 'proxy_password' || problem === 'proxy_auth')

  onDestroy(() => {
    if (busy === 'browser') void api.cancelAuthorization()
  })

  const close = () => (app.dialog = undefined)

  async function run(kind: NonNullable<typeof busy>, action: () => Promise<void>, done: string) {
    busy = kind
    error = undefined
    try {
      await action()
      app.notify(done)
      if (kind === 'save') close()
      password = ''
    } catch (reason) {
      const problem = failure(reason)
      if (problem.code !== 'cancelled') error = problem
    }
    busy = undefined
  }

  function save(event: Event) {
    event.preventDefault()
    void run('save', () => api.updateAccount(id, tidy(settings)), t('common.saved'))
  }

  function changePassword(event: Event) {
    event.preventDefault()
    void run('password', () => api.changePassword(id, password), t('account.passwordChanged'))
  }

  function reauthorize() {
    app.browserUrl = ''
    void run('browser', () => api.reauthorize(id), t('account.reauthorized'))
  }

  async function remove() {
    if (!(await app.ask(t('account.delete.confirm', { email }), t('account.delete')))) return
    if (await app.act(() => api.deleteAccount(id))) close()
  }
</script>

<Modal title={email} onclose={close}>
  {#if busy === 'browser'}
    <BrowserWait />
  {:else}
    <div class="stack">
      {#if live?.kind === 'needsLogin' || live?.kind === 'waiting'}
        <div class="notice"><FailureText value={failure(live)} /></div>
      {/if}

      {#if settings.auth.kind === 'oauth'}
        <button type="button" class:primary={live?.kind === 'needsLogin'} disabled={busy !== undefined} onclick={reauthorize}>
          {t('nav.signIn')}
        </button>
      {:else}
        <form class="password" onsubmit={changePassword}>
          <label class="field grow">
            <span>{t('account.newPassword')}</span>
            <input type="password" bind:value={password} autocomplete="off" />
          </label>
          <button disabled={busy !== undefined || !password}>
            {busy === 'password' ? t('account.signingIn') : t('account.changePassword')}
          </button>
        </form>
      {/if}
      {#if error}<FailureText value={error} />{/if}

      <form id="account" class="stack" onsubmit={save}>
        <label class="field">
          <span>{t('account.displayName')}</span>
          <input bind:value={settings.displayName} placeholder={t('account.displayName.hint')} autocomplete="name" />
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={settings.enabled} />
          <span>{t('account.enabled')}</span>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={settings.useIdle} />
          <span>{t('account.idle')}<br /><span class="small muted">{t('account.idle.hint')}</span></span>
        </label>
        <details open={proxyProblem}>
          <summary>{t('account.servers')}</summary>
          <div class="stack servers">
            <ServerFields bind:settings bind:plainAccepted {proxySaved} />
            <button type="button" disabled={busy !== undefined} onclick={() => run('smtp', () => api.checkSmtp(id), t('account.smtpOk'))}>
              {t('account.testSmtp')}
            </button>
          </div>
        </details>
      </form>
    </div>
  {/if}
  {#snippet footer()}
    <button type="button" class="danger" disabled={busy !== undefined} onclick={remove}>{t('account.delete')}</button>
    <span class="grow"></span>
    <button type="submit" form="account" class="primary" disabled={busy !== undefined || !isReady(settings, plainAccepted, proxySaved)}>
      {t('common.save')}
    </button>
  {/snippet}
</Modal>

<style>
  .password {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }

  summary {
    cursor: pointer;
  }

  .servers {
    margin-top: 14px;
  }
</style>
