<script lang="ts">
  import Archive from '@lucide/svelte/icons/archive'
  import ChevronDown from '@lucide/svelte/icons/chevron-down'
  import ChevronRight from '@lucide/svelte/icons/chevron-right'
  import CircleArrowUp from '@lucide/svelte/icons/circle-arrow-up'
  import FileText from '@lucide/svelte/icons/file-text'
  import FolderIcon from '@lucide/svelte/icons/folder'
  import Inbox from '@lucide/svelte/icons/inbox'
  import KeyRound from '@lucide/svelte/icons/key-round'
  import Mails from '@lucide/svelte/icons/mails'
  import PenLine from '@lucide/svelte/icons/pen-line'
  import Plus from '@lucide/svelte/icons/plus'
  import Send from '@lucide/svelte/icons/send'
  import Settings from '@lucide/svelte/icons/settings'
  import Settings2 from '@lucide/svelte/icons/settings-2'
  import ShieldAlert from '@lucide/svelte/icons/shield-alert'
  import Star from '@lucide/svelte/icons/star'
  import Trash2 from '@lucide/svelte/icons/trash-2'
  import { SvelteSet } from 'svelte/reactivity'
  import type { AccountState, Folder, FolderRole, Scope } from './api'
  import { app } from './app.svelte'
  import { failure, t } from './locale.svelte'

  const icons: Record<FolderRole, typeof Inbox> = {
    inbox: Inbox,
    sent: Send,
    drafts: FileText,
    trash: Trash2,
    junk: ShieldAlert,
    archive: Archive,
    all: Mails,
    flagged: Star,
  }

  /** 默认全部收起，否则账号多时要滚动很久才能看到后面的账号。 */
  const expanded = new SvelteSet<number>()

  /** 收起时看不到文件夹，改在账号上显示收件箱的未读数。 */
  const unread = (account: number) =>
    app.folders[account]?.find((folder) => folder.role === 'inbox')?.unread ?? 0

  function isCurrent(kind: Scope['kind'], id?: number): boolean {
    const { scope } = app
    return scope.kind === kind && (scope.kind === 'unified' || scope.id === id)
  }

  function stateText(state: AccountState | undefined): string {
    if (!state) return t('state.idle')
    if (state.kind === 'waiting') return t('state.waiting', { reason: failure(state).text })
    return t(`state.${state.kind}`)
  }

  function toggle(id: number) {
    if (!expanded.delete(id)) expanded.add(id)
  }

  const show = (scope: Scope) => app.act(() => app.show(scope))
  const label = (folder: Folder) => (folder.role ? t(`folder.${folder.role}`) : folder.name)
</script>

<nav aria-label={t('nav.menu')}>
  <button type="button" class="primary compose" onclick={() => app.compose()}>
    <PenLine size={16} />{t('nav.compose')}
  </button>

  <div class="tree">
    <button
      type="button"
      class="item"
      class:current={isCurrent('unified')}
      aria-current={isCurrent('unified')}
      onclick={() => show({ kind: 'unified' })}
    >
      <Inbox size={16} />
      <span class="grow ellipsis">{t('nav.unified')}</span>
      {#if app.unifiedUnread}<span class="count">{app.unifiedUnread}</span>{/if}
    </button>

    {#each app.accounts as account (account.id)}
      {@const state = app.states[account.id]}
      {@const open = expanded.has(account.id)}
      <section>
        <div class="account">
          <button
            type="button"
            class="icon"
            aria-expanded={open}
            aria-label="{open ? t('nav.collapse') : t('nav.expand')} {account.email}"
            onclick={() => toggle(account.id)}
          >
            {#if open}<ChevronDown size={16} />{:else}<ChevronRight size={16} />{/if}
          </button>
          <button
            type="button"
            class="item name"
            class:current={isCurrent('account', account.id)}
            title="{account.email} · {stateText(state)}"
            onclick={() => show({ kind: 'account', id: account.id })}
          >
            <span class="dot {state?.kind ?? 'idle'}"></span>
            <span class="grow ellipsis">{account.email}</span>
            {#if !open && unread(account.id)}<span class="count">{unread(account.id)}</span>{/if}
          </button>
          <button
            type="button"
            class="icon"
            title={t('nav.accountSettings')}
            aria-label="{t('nav.accountSettings')} {account.email}"
            onclick={() => (app.dialog = { kind: 'account', id: account.id })}
          >
            <Settings2 size={15} />
          </button>
        </div>
        {#if state?.kind === 'needsLogin'}
          <button
            type="button"
            class="link problem"
            onclick={() => (app.dialog = { kind: 'account', id: account.id })}
          >
            {t('nav.signIn')}
          </button>
        {:else if state?.kind === 'waiting'}
          <p class="problem small" title={state.message}>{stateText(state)}</p>
        {/if}
        {#if open}
          {#each app.folders[account.id] ?? [] as folder (folder.id)}
            {@const Icon = folder.role ? icons[folder.role] : FolderIcon}
            <button
              type="button"
              class="item folder"
              class:current={isCurrent('folder', folder.id)}
              aria-current={isCurrent('folder', folder.id)}
              disabled={!folder.selectable}
              title={folder.path}
              onclick={() => show({ kind: 'folder', id: folder.id })}
            >
              <Icon size={16} />
              <span class="grow ellipsis">{label(folder)}</span>
              {#if folder.unread}<span class="count">{folder.unread}</span>{/if}
            </button>
          {/each}
        {/if}
      </section>
    {/each}

    <button type="button" class="item add" onclick={() => (app.dialog = { kind: 'addAccount' })}>
      <Plus size={16} /><span>{t('nav.addAccount')}</span>
    </button>
  </div>

  <footer>
    {#if app.newVersion}
      <button type="button" class="item update" onclick={() => (app.dialog = { kind: 'update' })}>
        <CircleArrowUp size={16} />
        <span>{app.updateStage === 'ready' ? t('update.ready') : t('update.available', { version: app.newVersion })}</span>
      </button>
    {/if}
    <button type="button" class="item" onclick={() => (app.dialog = { kind: 'totp' })}>
      <KeyRound size={16} /><span>{t('nav.totp')}</span>
    </button>
    <button
      type="button"
      class="item"
      onclick={() => (app.dialog = { kind: 'settings', tab: 'general' })}
    >
      <Settings size={16} /><span>{t('nav.settings')}</span>
    </button>
  </footer>
</nav>

<style>
  nav {
    display: flex;
    flex-direction: column;
    min-height: 0;
    padding: calc(12px + env(safe-area-inset-top)) 0 calc(8px + env(safe-area-inset-bottom));
  }

  .compose {
    margin: 0 12px 12px;
    min-height: 36px;
  }

  .tree {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0 8px;
  }

  section {
    margin-top: 10px;
  }

  .item {
    justify-content: flex-start;
    width: 100%;
    gap: 10px;
    padding: 4px 10px;
    border-color: transparent;
    background: none;
    text-align: left;
  }

  .item.current,
  .item.current:hover {
    background: var(--selected);
  }

  .account {
    display: flex;
    align-items: center;
  }

  .account .icon {
    width: 24px;
    color: var(--muted);
  }

  /* 手机上点偏会打开整个账号，箭头需要足够宽。 */
  @media (pointer: coarse) {
    .account .icon {
      width: 40px;
    }
  }

  .name {
    flex: 1;
    min-width: 0;
    gap: 8px;
    padding: 4px 6px;
    font-weight: 600;
  }

  .folder {
    padding-left: 30px;
  }

  .count {
    color: var(--muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }

  .dot {
    width: 8px;
    height: 8px;
    flex: none;
    border-radius: 50%;
    background: var(--muted);
  }

  .dot.watching,
  .dot.polling {
    background: var(--ok);
  }

  .dot.connecting,
  .dot.syncing {
    background: var(--accent);
  }

  .dot.waiting {
    background: var(--star);
  }

  .dot.needsLogin {
    background: var(--danger);
  }

  .dot.disabled {
    background: none;
    border: 1px solid var(--muted);
  }

  .problem {
    margin: 0 8px 4px 30px;
    color: var(--warning);
  }

  .link.problem {
    color: var(--danger);
  }

  .add {
    margin-top: 10px;
    color: var(--muted);
  }

  .update {
    color: var(--accent);
  }

  footer {
    padding: 8px 8px 0;
    border-top: 1px solid var(--border);
  }
</style>
