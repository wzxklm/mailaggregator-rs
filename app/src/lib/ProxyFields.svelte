<script lang="ts" module>
  import type { Proxy } from './api'

  /** 填了用户名就必须有密码。`saved` 表示已经保存过密码，可以留空。 */
  export function proxyReady(proxy: Proxy | null, saved: boolean): boolean {
    if (!proxy) return true
    const { host, port, username, password } = proxy
    const validPort = port !== null && Number.isInteger(port) && port > 0 && port < 65536
    const login = username?.trim() ? saved || !!password : !password
    return host.trim() !== '' && validPort && login
  }

  /** 空的用户名视为不需要登录。密码中的空格可能有意义，不处理。 */
  export function tidyProxy(proxy: Proxy | null): Proxy | null {
    if (!proxy) return null
    const username = proxy.username?.trim() || null
    return {
      host: proxy.host.trim(),
      port: proxy.port,
      username,
      ...(username && proxy.password ? { password: proxy.password } : {}),
    }
  }
</script>

<script lang="ts">
  import { t } from './locale.svelte'

  interface Props {
    proxy: Proxy | null
    /** 已经保存过密码。 */
    saved?: boolean
  }
  let { proxy = $bindable(), saved = false }: Props = $props()
</script>

<label class="check">
  <input
    type="checkbox"
    bind:checked={
      () => proxy !== null,
      (on) => (proxy = on ? { host: '127.0.0.1', port: 1080, username: null } : null)
    }
  />
  <span>{t('account.proxy')}</span>
</label>
{#if proxy}
  <div class="proxy" role="group" aria-label={t('account.proxy.group')}>
    <label class="field">
      <span>{t('account.host')}</span>
      <input bind:value={proxy.host} autocomplete="off" autocapitalize="off" spellcheck="false" />
    </label>
    <label class="field">
      <span>{t('account.port')}</span>
      <input type="number" min="1" max="65535" bind:value={proxy.port} />
    </label>
  </div>
  <div class="login">
    <label class="field">
      <span>{t('account.proxy.user')}</span>
      <input
        bind:value={proxy.username}
        placeholder={t('account.proxy.user.hint')}
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
      />
    </label>
    <label class="field">
      <span>{t('account.proxy.password')}</span>
      <input
        type="password"
        bind:value={proxy.password}
        placeholder={saved && proxy.username ? t('account.proxy.password.saved') : ''}
        autocomplete="off"
      />
    </label>
  </div>
{/if}

<style>
  .proxy,
  .login {
    display: grid;
    grid-template-columns: 1fr 100px;
    gap: 8px;
  }

  .login {
    grid-template-columns: 1fr 1fr;
  }
</style>
