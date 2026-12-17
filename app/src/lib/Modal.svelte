<script lang="ts">
  import X from '@lucide/svelte/icons/x'
  import type { Snippet } from 'svelte'
  import { t } from './locale.svelte'
  import Toasts from './Toasts.svelte'

  interface Props {
    title: string
    onclose: () => void
    children: Snippet
    footer?: Snippet
    wide?: boolean
  }
  let { title, onclose, children, footer, wide = false }: Props = $props()

  let dialog: HTMLDialogElement

  $effect(() => {
    dialog.showModal()
  })

  function cancelled(event: Event) {
    event.preventDefault()
    onclose()
  }
</script>

<dialog bind:this={dialog} class:wide aria-label={title} oncancel={cancelled}>
  <header class="row">
    <h2 class="grow ellipsis">{title}</h2>
    <button type="button" class="icon" title={t('common.close')} aria-label={t('common.close')} onclick={onclose}>
      <X size={18} />
    </button>
  </header>
  <div class="content">{@render children()}</div>
  {#if footer}<footer class="row end">{@render footer()}</footer>{/if}
  <Toasts />
</dialog>

<style>
  dialog {
    width: min(520px, calc(100vw - 32px));
    max-height: min(760px, calc(100vh - 48px));
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--surface);
    color: inherit;
    box-shadow: var(--shadow);
  }

  dialog[open] {
    display: flex;
    flex-direction: column;
  }

  dialog.wide {
    width: min(820px, calc(100vw - 32px));
  }

  dialog::backdrop {
    background: rgb(10 15 25 / 45%);
  }

  header {
    padding: 12px 12px 12px 20px;
    border-bottom: 1px solid var(--border);
  }

  h2 {
    font-size: 16px;
  }

  .content {
    /* 基准高度不能为 0，否则 WebKit 会把内容压扁。 */
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
    padding: 20px;
  }

  footer {
    flex-wrap: wrap;
    padding: 12px 20px;
    border-top: 1px solid var(--border);
  }

  @media (max-width: 760px) {
    dialog,
    dialog.wide {
      width: 100vw;
      max-width: none;
      height: 100vh;
      max-height: none;
      border: 0;
      border-radius: 0;
      padding: env(safe-area-inset-top) 0 env(safe-area-inset-bottom);
    }
  }
</style>
