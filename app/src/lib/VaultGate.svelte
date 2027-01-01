<script lang="ts">
  import { api, type VaultStatus } from './api'
  import { app } from './app.svelte'
  import FailureText from './FailureText.svelte'
  import { failure, t, type Failure } from './locale.svelte'

  let { vault }: { vault: Exclude<VaultStatus, 'unlocked'> } = $props()

  let passphrase = $state('')
  let repeated = $state('')
  let busy = $state(false)
  let error: Failure | undefined = $state()

  const problem = $derived(
    passphrase.length < 8
      ? t('vault.passphrase.short')
      : passphrase !== repeated
        ? t('vault.passphrase.mismatch')
        : '',
  )

  async function run(action: () => Promise<unknown>) {
    busy = true
    error = undefined
    try {
      await action()
      await app.start()
    } catch (reason) {
      error = failure(reason)
    }
    busy = false
  }

  async function reset() {
    if (await app.ask(t('vault.reset.confirm'), t('vault.reset'))) await run(api.resetVault)
  }

  function submit(event: Event, action: () => Promise<unknown>) {
    event.preventDefault()
    void run(action)
  }
</script>

<main class="stack">
  <h1>{t(`vault.${vault}.title`)}</h1>

  {#if vault === 'locked'}
    <p>{t('vault.locked.text')}</p>
    <button type="button" class="primary" disabled={busy} onclick={() => run(api.unlock)}>
      {t('app.retry')}
    </button>
  {:else if vault === 'unavailable'}
    <p>{t('vault.unavailable.text')}</p>
    <!-- 用户在系统弹窗中拒绝访问时也会到这里，必须可以重来。 -->
    <p class="small muted">{t('vault.unavailable.retry')}</p>
    <button type="button" disabled={busy} onclick={() => run(api.unlock)}>{t('app.retry')}</button>
    <form class="stack" onsubmit={(event) => submit(event, () => api.createPassphrase(passphrase))}>
      <label class="field">
        <span>{t('vault.passphrase')}</span>
        <input type="password" autocomplete="new-password" bind:value={passphrase} />
      </label>
      <label class="field">
        <span>{t('vault.passphrase.repeat')}</span>
        <input type="password" autocomplete="new-password" bind:value={repeated} />
      </label>
      <p class="small muted">{t('vault.passphrase.forgotten')}</p>
      {#if passphrase && problem}<p class="small error">{problem}</p>{/if}
      <button class="primary" disabled={busy || problem !== ''}>
        {t('vault.passphrase.create')}
      </button>
    </form>
    <button type="button" disabled={busy} onclick={() => run(api.useSessionOnly)}>
      {t('vault.session')}
    </button>
  {:else if vault === 'passphrase_required'}
    <form
      class="stack"
      onsubmit={(event) => submit(event, () => api.unlockWithPassphrase(passphrase))}
    >
      <label class="field">
        <span>{t('vault.passphrase')}</span>
        <!-- svelte-ignore a11y_autofocus -->
        <input type="password" autocomplete="current-password" autofocus bind:value={passphrase} />
      </label>
      <button class="primary" disabled={busy || !passphrase}>{t('vault.unlock')}</button>
    </form>
    <button type="button" class="link" disabled={busy} onclick={reset}>{t('vault.forgot')}</button>
  {:else}
    <p>{t('vault.key_lost.text')}</p>
    <button type="button" class="danger" disabled={busy} onclick={reset}>{t('vault.reset')}</button>
  {/if}

  {#if error}<FailureText value={error} />{/if}
</main>

<style>
  main {
    max-width: 420px;
    margin: 0 auto;
    padding: calc(12vh + env(safe-area-inset-top)) 20px 20px;
  }

  h1 {
    font-size: 20px;
  }
</style>
