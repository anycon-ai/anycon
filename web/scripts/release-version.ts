// 构建时注入的版本号（`__APP_VERSION__`、`__PREVIEW_VERSION__`）：根 `Cargo.toml` 的 `[workspace.package] version`，
// 也就是这次 release 的版本。
//
// Web UI 和预览运行时由 hub 嵌入、跟 hub 同一个 release 发布，版本就是 hub 的版本。发版时改的是根 `Cargo.toml` 和
// protocol / sdk 的 package.json（CONTRIBUTING.md「发版」），`web/package.json` 是私有包，它的 version 不跟着发版改，
// 所以不用它。这个版本会出现在 web 设备自报的 `client.version`（管理页的设备列表）、「帮助与反馈」和支持邮件里，
// 读不到就让构建失败，不带一个错的版本号出去。
import { readFileSync } from 'node:fs'
import { fileURLToPath, URL } from 'node:url'

const CARGO_TOML = fileURLToPath(new URL('../../Cargo.toml', import.meta.url))

/** 从 `Cargo.toml` 的文本里取 `[workspace.package]` 一节的 `version`。没有这一节或这一项返回 `undefined`。 */
export function workspaceVersion(toml: string): string | undefined {
  let inSection = false
  for (const raw of toml.split(/\r?\n/)) {
    const line = raw.trim()
    if (line.startsWith('[')) {
      inSection = line === '[workspace.package]'
      continue
    }
    if (!inSection) continue
    const m = /^version\s*=\s*"([^"]+)"/.exec(line)
    if (m) return m[1]
  }
  return undefined
}

/** 这次构建的 release 版本。读不到根 `Cargo.toml` 或里面没有版本时抛错（构建失败）。 */
export function releaseVersion(path: string = CARGO_TOML): string {
  const version = workspaceVersion(readFileSync(path, 'utf8'))
  if (!version) throw new Error(`cannot read [workspace.package] version from ${path}`)
  return version
}
