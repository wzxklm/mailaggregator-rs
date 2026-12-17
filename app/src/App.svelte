<script lang="ts">
  import { onMount } from 'svelte'
  import { api, type Status } from './lib/api'
  import { detectLocale, translate, type MessageKey } from './lib/i18n'
  import SelfTest from './lib/SelfTest.svelte'

  const locale = detectLocale(navigator.languages)
  const t = (key: MessageKey, values?: Record<string, string | number>) =>
    translate(locale, key, values)

  let status: Status | undefined = $state()
  let failure = $state('')

  onMount(async () => {
    document.documentElement.lang = locale === 'zh' ? 'zh-CN' : 'en'
    try {
      status = await api.status()
    } catch (error) {
      failure = String(error)
    }
  })
</script>

<main>
  <h1>{t('app.title')}</h1>
  {#if failure}
    <p class="error">{t('app.failed', { reason: failure })}</p>
  {:else if status}
    <p>{t('app.empty')}</p>
    <p class="muted">{t(`vault.${status.vault}`)}</p>
    {#if status.selfTest}<SelfTest />{/if}
  {/if}
</main>

<style>
  main {
    max-width: 40rem;
    margin: 0 auto;
    padding: calc(2rem + env(safe-area-inset-top)) 1.5rem 2rem;
  }

  h1 {
    font-size: 1.25rem;
  }

  .muted {
    color: var(--muted);
  }

  .error {
    color: var(--danger);
  }
</style>
