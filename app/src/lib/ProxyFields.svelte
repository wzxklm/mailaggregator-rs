<script lang="ts">
  import type { Proxy } from './api'
  import { t } from './locale.svelte'

  let { proxy = $bindable() }: { proxy: Proxy | null } = $props()
</script>

<label class="check">
  <input
    type="checkbox"
    bind:checked={
      () => proxy !== null, (on) => (proxy = on ? { host: '127.0.0.1', port: 1080 } : null)
    }
  />
  <span>{t('account.proxy')}</span>
</label>
{#if proxy}
  <div class="proxy">
    <label class="field">
      <span>{t('account.host')}</span>
      <input bind:value={proxy.host} autocomplete="off" autocapitalize="off" spellcheck="false" />
    </label>
    <label class="field">
      <span>{t('account.port')}</span>
      <input type="number" min="1" max="65535" bind:value={proxy.port} />
    </label>
  </div>
{/if}

<style>
  .proxy {
    display: grid;
    grid-template-columns: 1fr 100px;
    gap: 8px;
  }
</style>
