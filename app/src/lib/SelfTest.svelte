<script lang="ts">
  // 只在自检模式下挂载：加载一封测试邮件，再模拟点击其中的链接。
  // 各项结果由 Rust 端根据实际收到的请求判断。
  import { onMount } from 'svelte'
  import { api } from './api'

  let frame: HTMLIFrameElement | undefined = $state()
  let url = $state('')
  let linkUrl = ''
  let step: 'document' | 'link' = 'document'

  const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

  onMount(async () => {
    try {
      const page = await api.selfTestPage()
      linkUrl = page.linkUrl
      url = page.url
      await wait(15_000)
      await api.selfTestFinish('timeout: iframe did not load')
    } catch (error) {
      await api.selfTestFinish(String(error))
    }
  })

  async function loaded() {
    if (!url || step !== 'document' || !frame) return
    step = 'link'
    // 留出时间，让图片以及（不应出现的）脚本请求到达。
    await wait(1500)
    frame.src = linkUrl
    await wait(1500)
    await api.selfTestFinish(null)
  }
</script>

{#if url}
  <iframe
    bind:this={frame}
    src={url}
    title="self test"
    sandbox=""
    referrerpolicy="no-referrer"
    onload={loaded}
  ></iframe>
{/if}

<style>
  iframe {
    width: 100%;
    height: 240px;
    border: 1px solid var(--border);
    background: #fff;
  }
</style>
