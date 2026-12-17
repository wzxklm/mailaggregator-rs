import { defineConfig } from '@playwright/test'

// 在浏览器中测试界面，Rust 端由 tests/backend.ts 模拟。
export default defineConfig({
  testDir: 'tests',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: 'list',
  use: {
    baseURL: 'http://localhost:4173',
    locale: 'zh-CN',
    viewport: { width: 1180, height: 760 },
    trace: 'retain-on-failure',
  },
  webServer: {
    command: 'npx vite preview --port 4173 --strictPort',
    url: 'http://localhost:4173',
    reuseExistingServer: !process.env.CI,
  },
})
