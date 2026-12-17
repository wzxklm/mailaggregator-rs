<script lang="ts">
  // 模态对话框会让其外的内容无法点击，因此对话框打开时提示显示在对话框内部。
  import X from '@lucide/svelte/icons/x'
  import { app } from './app.svelte'
  import { t } from './locale.svelte'
</script>

<div class="toasts" aria-live="polite">
  {#each app.toasts as toast (toast.id)}
    <div class="toast" class:bad={toast.kind === 'error'}>
      <div class="grow">
        {toast.text}
        {#if toast.detail && toast.detail !== toast.text}
          <details class="small">
            <summary>{t('common.details')}</summary>
            {toast.detail}
          </details>
        {/if}
      </div>
      <button type="button" class="icon" aria-label={t('common.close')} onclick={() => app.dismiss(toast.id)}>
        <X size={16} />
      </button>
    </div>
  {/each}
</div>

<style>
  .toasts {
    position: fixed;
    inset: auto 16px calc(16px + env(safe-area-inset-bottom)) auto;
    z-index: 10;
    width: min(380px, calc(100vw - 32px));
  }

  .toast {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-top: 8px;
    padding: 8px 8px 8px 14px;
    border: 1px solid var(--border);
    border-left: 4px solid var(--accent);
    border-radius: var(--radius);
    background: var(--raised);
    box-shadow: var(--shadow);
    overflow-wrap: anywhere;
  }

  .toast.bad {
    border-left-color: var(--danger);
  }

  .toast .grow {
    padding: 5px 0;
  }

  .toast details {
    color: var(--muted);
    user-select: text;
    -webkit-user-select: text;
  }
</style>
