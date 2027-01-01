<script lang="ts">
  import { onMount } from 'svelte'
  import AccountDialog from './lib/AccountDialog.svelte'
  import AddAccount from './lib/AddAccount.svelte'
  import { app } from './lib/app.svelte'
  import Compose from './lib/Compose.svelte'
  import { t } from './lib/locale.svelte'
  import MessageList from './lib/MessageList.svelte'
  import MoveDialog from './lib/MoveDialog.svelte'
  import Question from './lib/Question.svelte'
  import Reader from './lib/Reader.svelte'
  import SelfTest from './lib/SelfTest.svelte'
  import SettingsDialog from './lib/SettingsDialog.svelte'
  import Sidebar from './lib/Sidebar.svelte'
  import Toasts from './lib/Toasts.svelte'
  import TotpDialog from './lib/TotpDialog.svelte'
  import UpdateDialog from './lib/UpdateDialog.svelte'
  import VaultGate from './lib/VaultGate.svelte'

  const editing = $derived(app.dialog?.kind === 'account' ? app.account(app.dialog.id) : undefined)

  onMount(() => app.start())
</script>

{#if app.startError}
  <main class="failed stack">
    <p class="error" role="alert">{t('app.failed', { reason: app.startError })}</p>
    <button type="button" onclick={() => app.start()}>{t('app.retry')}</button>
  </main>
{:else if app.status?.selfTest}
  <SelfTest />
{:else if app.status && app.status.vault !== 'unlocked'}
  <VaultGate vault={app.status.vault} />
{:else if app.status}
  <main class="panes {app.pane}">
    <div class="pane side"><Sidebar /></div>
    <div class="pane list"><MessageList /></div>
    <div class="pane reader"><Reader /></div>
  </main>

  {#if app.dialog?.kind === 'compose'}
    <Compose seed={app.dialog.seed} />
  {:else if app.dialog?.kind === 'addAccount'}
    <AddAccount />
  {:else if editing}
    {#key editing.id}<AccountDialog account={editing} />{/key}
  {:else if app.dialog?.kind === 'settings'}
    <SettingsDialog tab={app.dialog.tab} />
  {:else if app.dialog?.kind === 'totp'}
    <TotpDialog />
  {:else if app.dialog?.kind === 'update' && app.update}
    <UpdateDialog update={app.update} />
  {:else if app.dialog?.kind === 'move'}
    <MoveDialog {...app.dialog} />
  {/if}
{/if}
{#if !app.dialog}<Toasts />{/if}
<Question />

<style>
  .failed {
    max-width: 480px;
    margin: 0 auto;
    padding: 12vh 20px;
  }

  .panes {
    display: grid;
    grid-template-columns: 232px minmax(280px, 360px) 1fr;
    height: 100%;
  }

  .pane {
    display: grid;
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
  }

  .pane.list,
  .pane.reader {
    border-left: 1px solid var(--border);
    background: var(--surface);
  }

  @media (max-width: 980px) {
    .panes {
      grid-template-columns: 190px minmax(240px, 300px) 1fr;
    }
  }

  /* 窄窗口和手机一次只显示一栏。 */
  @media (max-width: 760px) {
    .panes {
      grid-template-columns: 1fr;
    }

    .pane.list,
    .pane.reader {
      border: 0;
    }

    .panes.folders .pane:not(.side),
    .panes.list .pane:not(.list),
    .panes.reader .pane:not(.reader) {
      display: none;
    }
  }
</style>
