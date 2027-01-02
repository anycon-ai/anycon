// Web UI 和预览运行时由 hub 嵌入，随 hub 一起发布。构建时注入的版本号取自
// crates/hub/Cargo.toml，和节点的 anycon 版本无关。web/package.json 是私有包的清单，发版时不改 version。
// 管理页设备列表里 Web 设备自报的 client.version、「帮助与反馈」和支持邮件都用这个版本号。
// 读不到就让构建失败，避免发布带错版本号的 Web UI。
import { readFileSync } from 'node:fs'
import { fileURLToPath, URL } from 'node:url'

const CARGO_TOML = fileURLToPath(new URL('../../crates/hub/Cargo.toml', import.meta.url))

/** 从 `Cargo.toml` 的文本里取 `[package]` 一节的 `version`。没有这一节或这一项返回 `undefined`。 */
export function packageVersion(toml: string): string | undefined {
  let inSection = false
  for (const raw of toml.split(/\r?\n/)) {
    const line = raw.trim()
    if (line.startsWith('[')) {
      inSection = line === '[package]'
      continue
    }
    if (!inSection) continue
    const m = /^version\s*=\s*"([^"]+)"/.exec(line)
    if (m) return m[1]
  }
  return undefined
}

/** 这次构建的 release 版本。读不到 hub 的 `Cargo.toml` 或里面没有版本时抛错（构建失败）。 */
export function releaseVersion(path: string = CARGO_TOML): string {
  const message = `cannot read [package] version from ${path}`
  let toml: string
  try {
    toml = readFileSync(path, 'utf8')
  } catch (cause) {
    throw new Error(message, { cause })
  }
  const version = packageVersion(toml)
  if (!version) throw new Error(message)
  return version
}
