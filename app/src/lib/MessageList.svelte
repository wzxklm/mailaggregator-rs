<script lang="ts">
  import FolderInput from '@lucide/svelte/icons/folder-input'
  import LoaderCircle from '@lucide/svelte/icons/loader-circle'
  import MailOpen from '@lucide/svelte/icons/mail-open'
  import MailIcon from '@lucide/svelte/icons/mail'
  import Menu from '@lucide/svelte/icons/menu'
  import Paperclip from '@lucide/svelte/icons/paperclip'
  import PenLine from '@lucide/svelte/icons/pen-line'
  import RefreshCw from '@lucide/svelte/icons/refresh-cw'
  import Star from '@lucide/svelte/icons/star'
  import Trash2 from '@lucide/svelte/icons/trash-2'
  import X from '@lucide/svelte/icons/x'
  import type { Message } from './api'
  import { app } from './app.svelte'
  import { contactName, shortDate } from './format'
  import { currentLocale, t } from './locale.svelte'

  const title = $derived.by(() => {
    const { scope } = app
    if (scope.kind === 'unified') return t('nav.unified')
    if (scope.kind === 'account') return app.account(scope.id)?.email ?? ''
    const folder = app.folder(scope.id)
    return folder?.role ? t(`folder.${folder.role}`) : (folder?.name ?? '')
  })
  /** “已发送”和“草稿”中，收件人比发件人更有用。 */
  const outgoing = $derived.by(() => {
    const role = app.scope.kind === 'folder' ? app.folder(app.scope.id)?.role : undefined
    return role === 'sent' || role === 'drafts'
  })
  const selected = $derived(app.messages.filter((message) => app.checked.has(message.id)))
  const selectedIds = $derived(selected.map((message) => message.id))

  let list: HTMLElement | undefined = $state()

  const names = (message: Message) =>
    outgoing && message.to.length > 0
      ? message.to.map(contactName).join(', ')
      : contactName(message.from)

  function click(event: MouseEvent, message: Message) {
    if (event.ctrlKey || event.metaKey || app.checked.size > 0) toggle(message.id)
    else void app.open(message.id)
  }

  function toggle(id: number) {
    if (!app.checked.delete(id)) app.checked.add(id)
  }

  function scrolled() {
    if (list && list.scrollTop + list.clientHeight > list.scrollHeight - 600) {
      void app.act(() => app.more())
    }
  }

  function keydown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      app.step(event.key === 'ArrowDown' ? 1 : -1)
    } else if (event.key === 'Delete') {
      const ids = selectedIds.length > 0 ? selectedIds : app.openId ? [app.openId] : []
      if (ids.length > 0) void app.remove(ids)
    } else if (event.key === 'Escape') {
      app.checked.clear()
    }
  }

  $effect(() => {
    if (app.openId === undefined) return
    list?.querySelector(`[data-id="${app.openId}"]`)?.scrollIntoView({ block: 'nearest' })
  })
</script>

<section aria-label={title}>
  <header>
    {#if selected.length > 0}
      <div class="row bar">
        <button type="button" class="icon" title={t('list.clear')} aria-label={t('list.clear')} onclick={() => app.checked.clear()}>
          <X size={18} />
        </button>
        <span class="grow ellipsis">{t('list.selected', { count: selected.length })}</span>
        {#if selected.some((message) => !message.isRead)}
          <button type="button" class="icon" title={t('message.markRead')} aria-label={t('message.markRead')} onclick={() => app.setRead(selectedIds, true)}>
            <MailOpen size={17} />
          </button>
        {:else}
          <button type="button" class="icon" title={t('message.markUnread')} aria-label={t('message.markUnread')} onclick={() => app.setRead(selectedIds, false)}>
            <MailIcon size={17} />
          </button>
        {/if}
        <button type="button" class="icon" title={t('message.move')} aria-label={t('message.move')} onclick={() => app.startMove(selected)}>
          <FolderInput size={17} />
        </button>
        <button type="button" class="icon" title={t('common.delete')} aria-label={t('common.delete')} onclick={() => app.remove(selectedIds)}>
          <Trash2 size={17} />
        </button>
      </div>
    {:else}
      <div class="row bar">
        <button type="button" class="icon phone menu" aria-label={app.newVersion ? `${t('nav.menu')} · ${t('update.available', { version: app.newVersion })}` : t('nav.menu')} onclick={() => (app.pane = 'folders')}>
          <Menu size={20} />
          {#if app.newVersion}<span class="badge"></span>{/if}
        </button>
        <h1 class="grow ellipsis">{title}</h1>
        <button type="button" class="icon" title={t('list.sync')} aria-label={t('list.sync')} disabled={app.syncing || app.accounts.length === 0} onclick={() => app.sync()}>
          <RefreshCw size={17} class={app.syncing ? 'spin' : ''} />
        </button>
        <button type="button" class="icon phone" aria-label={t('nav.compose')} onclick={() => app.compose()}>
          <PenLine size={18} />
        </button>
      </div>
    {/if}
    <div class="row filters">
      <button type="button" aria-pressed={app.unreadOnly} onclick={() => app.act(() => app.filter({ unreadOnly: !app.unreadOnly }))}>
        {t('list.unread')}
      </button>
      <button type="button" aria-pressed={app.flaggedOnly} onclick={() => app.act(() => app.filter({ flaggedOnly: !app.flaggedOnly }))}>
        {t('list.flagged')}
      </button>
    </div>
  </header>

  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <ul bind:this={list} onscroll={scrolled} onkeydown={keydown}>
    {#each app.messages as message (message.id)}
      <li
        data-id={message.id}
        class:unread={!message.isRead}
        class:open={app.openId === message.id}
        class:checked={app.checked.has(message.id)}
      >
        <input
          type="checkbox"
          aria-label={t('list.select')}
          checked={app.checked.has(message.id)}
          onchange={() => toggle(message.id)}
        />
        <button type="button" class="message" aria-current={app.openId === message.id} onclick={(event) => click(event, message)}>
          <span class="line">
            <span class="from grow ellipsis">{names(message)}</span>
            {#if message.hasAttachments}
              <span class="mark" role="img" aria-label={t('list.attachment')}><Paperclip size={13} /></span>
            {/if}
            <time class="small muted">{shortDate(message.date, currentLocale())}</time>
          </span>
          <span class="subject ellipsis">{message.subject || t('list.noSubject')}</span>
          <span class="preview small muted ellipsis">{message.preview}</span>
        </button>
        <button
          type="button"
          class="icon star"
          class:on={message.isFlagged}
          title={message.isFlagged ? t('message.unflag') : t('message.flag')}
          aria-label={message.isFlagged ? t('message.unflag') : t('message.flag')}
          onclick={() => app.setFlagged([message.id], !message.isFlagged)}
        >
          <Star size={16} fill={message.isFlagged ? 'currentColor' : 'none'} />
        </button>
      </li>
    {/each}
    <li class="end">
      {#if app.accounts.length === 0}
        <p class="muted">{t('list.welcome')}</p>
        <button type="button" class="primary" onclick={() => (app.dialog = { kind: 'addAccount' })}>
          {t('nav.addAccount')}
        </button>
      {:else if app.loaded}
        {#if app.messages.length === 0}<p class="muted">{t('list.empty')}</p>{/if}
        {#if app.loadingOlder}
          <p class="row muted"><LoaderCircle size={16} class="spin" />{t('list.loadingOlder')}</p>
        {:else if app.hasOlder}
          <button type="button" onclick={() => app.loadOlder()}>{t('list.older')}</button>
        {/if}
      {/if}
    </li>
  </ul>
</section>

<style>
  .menu {
    position: relative;
  }

  .badge {
    position: absolute;
    top: 5px;
    right: 4px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
  }

  section {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  header {
    padding: calc(8px + env(safe-area-inset-top)) 12px 8px;
    border-bottom: 1px solid var(--border);
  }

  .bar {
    min-height: 40px;
    gap: 4px;
  }

  h1 {
    font-size: 16px;
  }

  .filters button {
    min-height: 26px;
    padding: 2px 12px;
    border-radius: 13px;
    font-size: 12px;
  }

  .filters button[aria-pressed='true'] {
    border-color: var(--accent);
    background: var(--selected);
  }

  ul {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    margin: 0;
    padding: 0 0 env(safe-area-inset-bottom);
    list-style: none;
  }

  li {
    display: flex;
    align-items: flex-start;
    padding: 0 4px 0 12px;
    border-bottom: 1px solid var(--border);
  }

  li:not(.end) {
    content-visibility: auto;
    contain-intrinsic-size: auto 79px;
  }

  li:not(.end):hover {
    background: var(--hover);
  }

  li.open,
  li.checked,
  li.open:hover,
  li.checked:hover {
    background: var(--selected);
  }

  li > input {
    margin-top: 12px;
  }

  .message {
    flex: 1;
    flex-direction: column;
    align-items: stretch;
    min-width: 0;
    gap: 0;
    padding: 9px 4px 9px 10px;
    border: 0;
    border-radius: 0;
    background: none;
    text-align: left;
  }

  .message:hover:not(:disabled) {
    background: none;
  }

  .message:focus-visible {
    outline-offset: -2px;
  }

  .line {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .mark {
    display: inline-flex;
    color: var(--muted);
  }

  .unread .from,
  .unread .subject {
    font-weight: 650;
  }

  .unread .from::before {
    content: '';
    display: inline-block;
    width: 7px;
    height: 7px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--accent);
    vertical-align: 1px;
  }

  .preview {
    min-height: 18px;
  }

  .star {
    margin-top: 4px;
    color: var(--muted);
    opacity: 0.6;
  }

  .star.on {
    color: var(--star);
    opacity: 1;
  }

  .end {
    flex-direction: column;
    align-items: center;
    gap: 12px;
    padding: 24px 16px;
    border: 0;
  }

  @media (min-width: 761px) {
    .phone {
      display: none;
    }
  }
</style>
