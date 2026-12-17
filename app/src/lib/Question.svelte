<script lang="ts">
  import { app } from './app.svelte'
  import { t } from './locale.svelte'

  let question: HTMLDialogElement | undefined = $state()

  $effect(() => {
    question?.showModal()
  })
</script>

{#if app.question}
  {@const { text, confirm, danger, answer } = app.question}
  <dialog
    bind:this={question}
    class="question"
    aria-label={confirm}
    oncancel={(event) => {
      event.preventDefault()
      answer(false)
    }}
  >
    <p>{text}</p>
    <div class="row end">
      <button type="button" onclick={() => answer(false)}>{t('common.cancel')}</button>
      <button type="button" class:danger class:primary={!danger} onclick={() => answer(true)}>
        {confirm}
      </button>
    </div>
  </dialog>
{/if}

<style>
  .question {
    width: min(420px, calc(100vw - 32px));
    padding: 20px;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--surface);
    color: inherit;
    box-shadow: var(--shadow);
  }

  .question::backdrop {
    background: rgb(10 15 25 / 45%);
  }

  .question p {
    margin-bottom: 20px;
  }
</style>
