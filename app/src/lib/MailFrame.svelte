<script lang="ts">
  // 邮件正文只能显示在这里：沙箱不带任何权限，链接由 Rust 端拦截后打开。
  let { src, title }: { src: string; title: string } = $props()
</script>

{#key src}
  <iframe {src} {title} sandbox="" referrerpolicy="no-referrer"></iframe>
{/key}

<style>
  iframe {
    display: block;
    width: 100%;
    height: 100%;
    border: 0;
    background: var(--surface);
  }
</style>
