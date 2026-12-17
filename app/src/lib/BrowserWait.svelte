<script lang="ts">
  import LoaderCircle from '@lucide/svelte/icons/loader-circle'
  import { api } from './api'
  import { app } from './app.svelte'
  import { t } from './locale.svelte'
</script>

<div class="stack" role="status">
  <p class="row"><LoaderCircle size={18} class="spin" />{t('account.waiting')}</p>
  {#if app.browserUrl}
    <p class="notice">{t('account.browserFailed')}</p>
    <textarea readonly rows="4" aria-label={t('account.copy')}>{app.browserUrl}</textarea>
    <button type="button" onclick={() => app.act(() => api.copySecret(app.browserUrl))}>
      {t('account.copy')}
    </button>
  {/if}
  <button type="button" onclick={() => api.cancelAuthorization()}>{t('common.cancel')}</button>
</div>
