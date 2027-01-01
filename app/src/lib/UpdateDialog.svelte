<script lang="ts">
  import { api, type UpdateInfo } from './api'
  import { app } from './app.svelte'
  import { fileSize } from './format'
  import { t } from './locale.svelte'
  import Modal from './Modal.svelte'

  let { update }: { update: UpdateInfo } = $props()

  const stage = $derived(app.updateStage)
  const progress = $derived(app.updateProgress)
  /** 手机上由系统替换应用，不会自动重新打开。 */
  const mobile = $derived(app.status?.mobile ?? false)

  function close() {
    // 桌面端装完会立即重启，此时不能回去写信。
    if (stage !== 'installing' || mobile) app.dialog = undefined
  }
</script>

<Modal title={t('update.title')} onclose={close}>
  <div class="stack">
    <p>{t('update.found', { version: update.version, current: app.status?.version ?? '' })}</p>

    {#if !update.installable}
      <p class="notice">{t('update.manual')}</p>
    {:else if stage === 'downloading'}
      <progress value={progress?.total ? progress.received / progress.total : undefined} aria-label={t('update.downloading')}></progress>
      <p class="small muted" role="status">
        {t('update.downloading')}
        {#if progress}{fileSize(progress.received)}{#if progress.total}&nbsp;/ {fileSize(progress.total)}{/if}{/if}
      </p>
    {:else if stage === 'installing'}
      <p role="status">{mobile ? t('update.confirm') : t('update.installing')}</p>
    {:else}
      <p class="small muted">{mobile ? t('update.hint.mobile') : t('update.hint')}</p>
    {/if}

    {#if update.installable && update.notice}
      <p class="notice">{t(`update.notice.${update.notice}`)}</p>
    {/if}
    <div>
      <button type="button" class="link" onclick={() => app.act(api.openReleasePage)}>{t('update.page')}</button>
    </div>
  </div>

  {#snippet footer()}
    {#if stage === 'idle'}
      <button type="button" onclick={() => app.skipUpdate()}>{t('update.skip')}</button>
    {/if}
    {#if update.installable}
      <button
        type="button"
        class="primary"
        disabled={stage === 'downloading' || (stage === 'installing' && !mobile)}
        onclick={() => app.startUpdate()}
      >
        {stage === 'idle' || stage === 'downloading' ? t('update.start') : mobile ? t('update.install.mobile') : t('update.install')}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  progress {
    width: 100%;
    accent-color: var(--accent);
  }
</style>
