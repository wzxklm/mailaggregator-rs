<script lang="ts">
  import { t, type Failure } from './locale.svelte'

  let { value }: { value: Failure } = $props()
</script>

<div class="error" role="alert">
  {value.text}
  {#if value.detail && value.detail !== value.text}
    <details class="small">
      <summary>{t('common.details')}</summary>
      {value.detail}
    </details>
  {/if}
</div>

<style>
  details {
    color: var(--muted);
    overflow-wrap: anywhere;
  }
</style>
