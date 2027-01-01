<script lang="ts" module>
  import type { AccountSettings, Endpoint } from './api'
  import { proxyReady, tidyProxy } from './ProxyFields.svelte'

  export function emptySettings(user = ''): AccountSettings {
    return {
      displayName: null,
      user,
      imap: { host: '', port: 993, security: 'tls' },
      smtp: { host: '', port: 465, security: 'tls' },
      auth: { kind: 'password' },
      proxy: null,
      enabled: true,
      useIdle: true,
    }
  }

  const validPort = (port: number | null) =>
    port !== null && Number.isInteger(port) && port > 0 && port < 65536
  const isPlain = (settings: AccountSettings) =>
    settings.imap.security === 'plain' || settings.smtp.security === 'plain'

  /** 设置填写完整，并且不加密的连接已得到用户确认。`proxySaved` 表示已保存过代理密码。 */
  export function isReady(
    settings: AccountSettings,
    plainAccepted: boolean,
    proxySaved = false,
  ): boolean {
    const complete = (e: { host: string; port: number }) => e.host.trim() !== '' && validPort(e.port)
    return (
      settings.user.trim() !== '' &&
      complete(settings.imap) &&
      complete(settings.smtp) &&
      proxyReady(settings.proxy, proxySaved) &&
      (!isPlain(settings) || plainAccepted)
    )
  }

  /** 去掉首尾空格，并把空的显示名称视为未填写。 */
  export function tidy(settings: AccountSettings): AccountSettings {
    const trim = <T extends { host: string }>(e: T): T => ({ ...e, host: e.host.trim() })
    return {
      ...settings,
      displayName: settings.displayName?.trim() || null,
      user: settings.user.trim(),
      imap: trim(settings.imap),
      smtp: trim(settings.smtp),
      proxy: tidyProxy(settings.proxy),
    }
  }

  const PORTS = {
    imap: { tls: 993, starttls: 143, plain: 143 },
    smtp: { tls: 465, starttls: 587, plain: 25 },
  }
</script>

<script lang="ts">
  import { t } from './locale.svelte'
  import ProxyFields from './ProxyFields.svelte'

  interface Props {
    settings: AccountSettings
    plainAccepted: boolean
    /** 已经保存过代理密码。 */
    proxySaved?: boolean
  }
  let { settings = $bindable(), plainAccepted = $bindable(), proxySaved = false }: Props = $props()

  /** 端口仍是默认值时随加密方式变化，用户改过的不动。 */
  function changeSecurity(kind: 'imap' | 'smtp', security: Endpoint['security']) {
    const endpoint = settings[kind]
    if (endpoint.port === PORTS[kind][endpoint.security]) endpoint.port = PORTS[kind][security]
    endpoint.security = security
    plainAccepted = false
  }
</script>

<label class="field">
  <span>{t('account.user')}</span>
  <input bind:value={settings.user} autocomplete="off" autocapitalize="off" spellcheck="false" />
</label>

{#each ['imap', 'smtp'] as const as kind (kind)}
  <div role="group" aria-labelledby="server-{kind}">
    <h3 id="server-{kind}">{t(`account.${kind}`)}</h3>
    <div class="server">
      <label class="field host">
        <span>{t('account.host')}</span>
        <input bind:value={settings[kind].host} autocomplete="off" autocapitalize="off" spellcheck="false" />
      </label>
      <label class="field">
        <span>{t('account.security')}</span>
        <select bind:value={() => settings[kind].security, (value) => changeSecurity(kind, value)}>
          <option value="tls">{t('account.security.tls')}</option>
          <option value="starttls">{t('account.security.starttls')}</option>
          <option value="plain">{t('account.security.plain')}</option>
        </select>
      </label>
      <label class="field">
        <span>{t('account.port')}</span>
        <input type="number" min="1" max="65535" bind:value={settings[kind].port} />
      </label>
    </div>
  </div>
{/each}

{#if isPlain(settings)}
  <label class="check notice">
    <input type="checkbox" bind:checked={plainAccepted} />
    <span>{t('account.plain')}</span>
  </label>
{/if}

<ProxyFields bind:proxy={settings.proxy} saved={proxySaved} />

<style>
  h3 {
    margin-bottom: 6px;
    font-size: inherit;
  }

  .server {
    display: grid;
    grid-template-columns: 1fr 120px 88px;
    gap: 8px;
  }

  @media (max-width: 480px) {
    .server {
      grid-template-columns: 1fr 1fr;
    }

    .host {
      grid-column: 1 / -1;
    }
  }
</style>
