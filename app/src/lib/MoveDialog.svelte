<script lang="ts">
  import { app } from './app.svelte'
  import { t } from './locale.svelte'
  import Modal from './Modal.svelte'

  interface Props {
    ids: number[]
    accountId: number
    folderId: number
  }
  let { ids, accountId, folderId }: Props = $props()

  const targets = $derived(
    (app.folders[accountId] ?? []).filter((f) => f.selectable && f.id !== folderId),
  )

  function choose(folder: number) {
    // 关闭对话框后属性随之失效，必须先取出。
    const moving = ids
    app.dialog = undefined
    void app.move(moving, folder)
  }
</script>

<Modal title={t('message.move.title')} onclose={() => (app.dialog = undefined)}>
  {#each targets as folder (folder.id)}
    <button type="button" class="plain" title={folder.path} onclick={() => choose(folder.id)}>
      <span class="ellipsis">{folder.role ? t(`folder.${folder.role}`) : folder.name}</span>
    </button>
  {/each}
</Modal>

<style>
  button {
    justify-content: flex-start;
    width: 100%;
  }
</style>
