// 供更新测试使用的静态文件服务器。用法：node scripts/static-server.mjs <目录> <端口>
import { createReadStream, statSync } from 'node:fs'
import { createServer } from 'node:http'
import { join } from 'node:path'

const [directory, port] = process.argv.slice(2)
createServer((request, response) => {
  // URL 会消去 `..`，因此不会离开目录。
  const path = join(directory, decodeURIComponent(new URL(request.url, 'http://localhost').pathname))
  const size = statSync(path, { throwIfNoEntry: false })
  console.log(`${request.method} ${request.url} ${size?.isFile() ? 200 : 404}`)
  if (!size?.isFile()) return response.writeHead(404).end()
  response.writeHead(200, { 'content-length': size.size })
  createReadStream(path).pipe(response)
}).listen(Number(port))
