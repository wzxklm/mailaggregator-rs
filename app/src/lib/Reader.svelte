<script lang="ts">
  import ArrowLeft from '@lucide/svelte/icons/arrow-left'
  import Download from '@lucide/svelte/icons/download'
  import FolderInput from '@lucide/svelte/icons/folder-input'
  import Forward from '@lucide/svelte/icons/forward'
  import Languages from '@lucide/svelte/icons/languages'
  import LoaderCircle from '@lucide/svelte/icons/loader-circle'
  import MailIcon from '@lucide/svelte/icons/mail'
  import MailOpen from '@lucide/svelte/icons/mail-open'
  import Reply from '@lucide/svelte/icons/reply'
  import ReplyAll from '@lucide/svelte/icons/reply-all'
  import Sparkles from '@lucide/svelte/icons/sparkles'
  import Star from '@lucide/svelte/icons/star'
  import Trash2 from '@lucide/svelte/icons/trash-2'
  import X from '@lucide/svelte/icons/x'
  import { SvelteSet } from 'svelte/reactivity'
  import { api, type AiTask, type Attachment, type Contact } from './api'
  import { app } from './app.svelte'
  import FailureText from './FailureText.svelte'
  import { fileSize, fullDate } from './format'
  import { currentLocale, failure, t, type Failure } from './locale.svelte'
  import MailFrame from './MailFrame.svelte'

  const message = $derived(app.opened?.detail)
  const files = $derived(message?.attachments.filter((file) => !file.inline) ?? [])

  let ai: { task: AiTask; url?: string; truncated?: boolean; error?: Failure } | undefined =
    $state()
  const saving = new SvelteSet<number>()

  // 换了邮件，原来的 AI 结果不再适用。
  $effect(() => {
    void app.openId
    ai = undefined
  })

  async function ask(task: AiTask) {
    const id = message?.id
    if (id === undefined) return
    ai = { task }
    const current = ai
    try {
      const answer = await api.askAi(id, task)
      if (ai === current) ai = { task, ...answer }
    } catch (error) {
      if (ai === current) ai = { task, error: failure(error) }
    }
  }

  async function save(file: Attachment) {
    saving.add(file.id)
    await app.act(async () => {
      if (await api.saveAttachment(file.id)) {
        app.notify(t('message.savedFile', { name: file.fileName }))
      }
    })
    saving.delete(file.id)
  }

  const people = (contacts: Contact[]) =>
    contacts.map((c) => (c.name ? `${c.name} <${c.address}>` : c.address)).join(', ')
</script>

<article aria-label={message?.subject || t('message.none')}>
  {#if app.openId === undefined}
    <p class="empty muted">{t('message.none')}</p>
  {:else}
    <div class="toolbar">
      <button type="button" class="icon phone" aria-label={t('common.back')} onclick={() => app.closeMessage()}>
        <ArrowLeft size={20} />
      </button>
      {#if message}
        {@const { id, isRead, isFlagged } = message}
        <div class="replies">
        <button type="button" class="plain" title={t('message.reply')} aria-label={t('message.reply')} onclick={() => app.reply(id, 'reply')}>
          <Reply size={17} /><span class="label">{t('message.reply')}</span>
        </button>
        <button type="button" class="plain" title={t('message.replyAll')} aria-label={t('message.replyAll')} onclick={() => app.reply(id, 'replyAll')}>
          <ReplyAll size={17} /><span class="label">{t('message.replyAll')}</span>
        </button>
        <button type="button" class="plain" title={t('message.forward')} aria-label={t('message.forward')} onclick={() => app.reply(id, 'forward')}>
          <Forward size={17} /><span class="label">{t('message.forward')}</span>
        </button>
        </div>
        <span class="grow"></span>
        <button type="button" class="icon" title={t('ai.translate')} aria-label={t('ai.translate')} onclick={() => ask('translate')}>
          <Languages size={17} />
        </button>
        <button type="button" class="icon" title={t('ai.summarize')} aria-label={t('ai.summarize')} onclick={() => ask('summarize')}>
          <Sparkles size={17} />
        </button>
        <button
          type="button"
          class="icon"
          title={isRead ? t('message.markUnread') : t('message.markRead')}
          aria-label={isRead ? t('message.markUnread') : t('message.markRead')}
          onclick={() => app.setRead([id], !isRead)}
        >
          {#if isRead}<MailIcon size={17} />{:else}<MailOpen size={17} />{/if}
        </button>
        <button
          type="button"
          class="icon"
          class:starred={isFlagged}
          title={isFlagged ? t('message.unflag') : t('message.flag')}
          aria-label={isFlagged ? t('message.unflag') : t('message.flag')}
          onclick={() => app.setFlagged([id], !isFlagged)}
        >
          <Star size={17} fill={isFlagged ? 'currentColor' : 'none'} />
        </button>
        <button type="button" class="icon" title={t('message.move')} aria-label={t('message.move')} onclick={() => app.startMove([message])}>
          <FolderInput size={17} />
        </button>
        <button type="button" class="icon" title={t('common.delete')} aria-label={t('common.delete')} onclick={() => app.remove([id])}>
          <Trash2 size={17} />
        </button>
      {/if}
    </div>

    {#if app.openFailure}
      <div class="empty stack">
        <FailureText value={app.openFailure} />
        <button type="button" onclick={() => app.openId && app.open(app.openId)}>{t('app.retry')}</button>
      </div>
    {:else if !app.opened || !message}
      <p class="empty muted"><LoaderCircle size={18} class="spin" /> {t('common.loading')}</p>
    {:else}
      <header>
        <h2>{message.subject || t('list.noSubject')}</h2>
        <div class="row sender">
          <span class="grow from">{people([message.from])}</span>
          <time class="small muted">{fullDate(message.date, currentLocale())}</time>
        </div>
        {#if message.to.length}
          <p class="people small muted">{t('message.to')}: {people(message.to)}</p>
        {/if}
        {#if message.cc.length}
          <p class="people small muted">{t('message.cc')}: {people(message.cc)}</p>
        {/if}
        {#if files.length}
          <div class="files">
            {#each files as file (file.id)}
              <button
                type="button"
                title="{t('message.save')}: {file.fileName}"
                disabled={saving.has(file.id)}
                onclick={() => save(file)}
              >
                {#if saving.has(file.id)}<LoaderCircle size={15} class="spin" />{:else}<Download size={15} />{/if}
                <span class="ellipsis">{file.fileName}</span>
                <span class="small muted">{fileSize(file.size)}</span>
              </button>
            {/each}
          </div>
        {/if}
      </header>

      {#if app.opened.blockedImages}
        <div class="notice row images">
          <span class="grow small">{t('message.images.blocked')}</span>
          <button type="button" onclick={() => app.open(message.id, true)}>{t('message.images.load')}</button>
        </div>
      {/if}

      {#if ai}
        <section class="ai" aria-label={t(`ai.${ai.task}`)}>
          <div class="row">
            <strong class="grow">{t(`ai.${ai.task}`)}</strong>
            <button type="button" class="icon" aria-label={t('common.close')} onclick={() => (ai = undefined)}>
              <X size={16} />
            </button>
          </div>
          {#if ai.error}
            <FailureText value={ai.error} />
            {#if ai.error.code.startsWith('ai_')}
              <button type="button" onclick={() => (app.dialog = { kind: 'settings', tab: 'ai' })}>
                {t('ai.setup')}
              </button>
            {/if}
          {:else if ai.url}
            {#if ai.truncated}<p class="small muted">{t('ai.truncated')}</p>{/if}
            <div class="answer"><MailFrame src={ai.url} title={t(`ai.${ai.task}`)} /></div>
          {:else}
            <p class="muted"><LoaderCircle size={16} class="spin" /> {t('ai.working')}</p>
          {/if}
        </section>
      {/if}

      <div class="body"><MailFrame src={app.opened.url} title={message.subject || t('list.noSubject')} /></div>
    {/if}
  {/if}
</article>

<style>
  article {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    padding: env(safe-area-inset-top) 0 env(safe-area-inset-bottom);
  }

  .toolbar {
    display: flex;
    align-items: center;
    gap: 2px;
    min-height: 49px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }

  .replies {
    display: flex;
    gap: 2px;
  }

  .replies .plain {
    padding: 4px 10px;
  }

  .empty {
    margin: auto;
    padding: 24px;
    text-align: center;
  }

  header {
    max-height: 45%;
    overflow-y: auto;
    padding: 14px 18px;
    border-bottom: 1px solid var(--border);
    user-select: text;
    -webkit-user-select: text;
  }

  h2 {
    margin-bottom: 8px;
    font-size: 18px;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }

  .from,
  .people {
    overflow-wrap: anywhere;
  }

  .people {
    margin-top: 2px;
  }

  .files {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }

  .files button {
    max-width: 280px;
  }

  .images {
    border-radius: 0;
    padding: 6px 18px;
  }

  .starred {
    color: var(--star);
  }

  .ai {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 12px 12px 18px;
    border-bottom: 1px solid var(--border);
    background: var(--bg);
  }

  .ai > button {
    align-self: flex-start;
  }

  .answer {
    height: 34vh;
    min-height: 90px;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
    resize: vertical;
  }

  .body {
    flex: 1;
    min-height: 0;
  }

  @media (min-width: 761px) {
    .phone {
      display: none;
    }
  }

  @media (min-width: 761px) and (max-width: 1080px) {
    .label {
      display: none;
    }
  }

  /* 手机上一行放不下全部按钮，把回复和转发移到底部。 */
  @media (max-width: 760px) {
    article {
      position: relative;
    }

    .replies {
      position: absolute;
      inset: auto 0 0;
      justify-content: space-around;
      padding: 6px 4px calc(6px + env(safe-area-inset-bottom));
      border-top: 1px solid var(--border);
      background: var(--surface);
    }

    .body {
      margin-bottom: 49px;
    }

    .sender {
      flex-wrap: wrap;
      gap: 0 10px;
    }

    .from {
      flex-basis: 100%;
    }
  }
</style>
