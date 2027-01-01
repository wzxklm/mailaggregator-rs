#!/usr/bin/env node
// 为安装包签名，生成应用检查更新时读取的 latest.json。
// 用法：node scripts/update-manifest.mjs <安装包目录> <版本> <下载地址前缀> [--partial]
//
// 缺少任何一个平台都会失败；--partial 只用于测试。
// 签名密钥来自 TAURI_SIGNING_PRIVATE_KEY 和 TAURI_SIGNING_PRIVATE_KEY_PASSWORD。
// 公钥取自 tauri.conf.json，也可以用 UPDATER_PUBKEY 指定。两者不匹配时失败：
// 否则只有到了用户的设备上，更新才会全部被拒绝。
import { execFileSync } from 'node:child_process'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('..', import.meta.url))
const [directory, version, base, partial] = process.argv.slice(2)
if (!directory || !version || !base) throw new Error('用法：update-manifest.mjs <目录> <版本> <地址前缀> [--partial]')

// 键名由更新插件规定：系统-架构-安装方式。
const packages = {
  'windows-x86_64-nsis': `MailAggregator_${version}_x64-setup.exe`,
  'darwin-aarch64-app': `MailAggregator_${version}_aarch64.app.tar.gz`,
  'darwin-x86_64-app': `MailAggregator_${version}_x64.app.tar.gz`,
  'linux-x86_64-deb': `MailAggregator_${version}_amd64.deb`,
  'linux-x86_64-appimage': `MailAggregator_${version}_amd64.AppImage`,
}

const config = JSON.parse(readFileSync(join(root, 'app/src-tauri/tauri.conf.json'), 'utf8'))
const pubkey = process.env.UPDATER_PUBKEY || config.plugins.updater.pubkey

const lines = (base64) => Buffer.from(base64, 'base64').toString().split('\n')

/** 按 minisign 的格式验证签名，以及签名中记录的版本。 */
function check(data, signature) {
  const key = Buffer.from(lines(pubkey)[1], 'base64')
  const [, encoded, comment, global] = lines(signature)
  const signed = Buffer.from(encoded, 'base64')
  const trusted = comment.replace(/^trusted comment: /, '')
  const publicKey = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]),
    format: 'der',
    type: 'spki',
  })
  const digest = createHash('blake2b512').update(data).digest()
  return (
    signed.subarray(0, 2).toString() === 'ED' &&
    signed.subarray(2, 10).equals(key.subarray(2, 10)) &&
    verify(null, digest, publicKey, signed.subarray(10)) &&
    verify(
      null,
      Buffer.concat([signed.subarray(10), Buffer.from(trusted)]),
      publicKey,
      Buffer.from(global, 'base64'),
    ) &&
    trusted.split('\t').includes(`version:${version}`)
  )
}

function sign(path) {
  const cli = join(root, 'app/node_modules/@tauri-apps/cli/tauri.js')
  execFileSync(process.execPath, [cli, 'signer', 'sign', '--app-version', version, resolve(path)], {
    // 签名会输出到标准输出，只保留错误信息。
    stdio: ['ignore', 'ignore', 'inherit'],
  })
  const signature = readFileSync(`${path}.sig`, 'utf8').trim()
  rmSync(`${path}.sig`)
  return signature
}

const url = (name) => `${base}/${encodeURIComponent(name)}`
const missing = []
const platforms = {}
for (const [target, name] of Object.entries(packages)) {
  const path = join(directory, name)
  if (!existsSync(path)) {
    missing.push(name)
    continue
  }
  const signature = sign(path)
  if (!check(readFileSync(path), signature)) throw new Error(`${name} 的签名与公钥不匹配`)
  platforms[target] = { url: url(name), signature }
}

const manifest = { version, pub_date: new Date().toISOString(), platforms }
const apk = readdirSync(directory).filter((name) => name.endsWith('.apk'))
if (apk.length > 1) throw new Error(`有多个 APK：${apk.join('、')}`)
if (apk.length === 1) {
  const data = readFileSync(join(directory, apk[0]))
  manifest.android = {
    url: url(apk[0]),
    sha256: createHash('sha256').update(data).digest('hex'),
    size: data.length,
  }
} else missing.push('APK')

if (missing.length && partial !== '--partial') throw new Error(`缺少安装包：${missing.join('、')}`)
if (missing.length) console.log(`缺少：${missing.join('、')}`)
writeFileSync(join(directory, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`)
console.log(`latest.json：${Object.keys(platforms).join('、')}${manifest.android ? '、android' : ''}`)
