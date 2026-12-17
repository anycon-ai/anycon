//! 工具行、审批卡片里的路径怎么显示（web/DESIGN.md「工具行」）：相对会话的工作目录，外面的保留绝对路径、家目录缩成 `~`。
//! 显示时目录和文件名分开：一行放不下时截掉目录，文件名始终完整。

export interface DisplayPath {
  /** 目录部分，带末尾的 `/`；没有目录时是空串。 */
  dir: string
  /** 最后一段（文件名或目录名）。 */
  name: string
  /** 完整的原始路径（悬停提示里用）。 */
  full: string
}

/**
 * macOS 上 `/var`、`/tmp`、`/etc` 是 `/private/…` 的链接：agent 给的路径和项目登记的路径可能一个带一个不带。
 * 比较之前两边都去掉这个前缀。
 */
function unalias(path: string): string {
  return /^\/private\/(var|tmp|etc)(\/|$)/.test(path) ? path.slice('/private'.length) : path
}

function trimSlash(path: string): string {
  return path.length > 1 ? path.replace(/\/+$/, '') : path
}

/**
 * 家目录缩成 `~`。节点没有报 HOME，按常见的位置推断：`/Users/<名字>`（macOS）、`/home/<名字>`（Linux）、`/root`。
 */
function tildeHome(path: string): string {
  const m = /^(\/Users\/[^/]+|\/home\/[^/]+|\/root)(\/.*)?$/.exec(path)
  if (!m) return path
  return `~${m[2] ?? ''}`
}

/** 拆成目录（带末尾的 `/`）和最后一段。 */
export function splitDisplay(shown: string, full: string): DisplayPath {
  const body = shown.length > 1 ? shown.replace(/\/+$/, '') : shown
  const at = body.lastIndexOf('/')
  if (at < 0) return { dir: '', name: body, full }
  return { dir: body.slice(0, at + 1), name: body.slice(at + 1), full }
}

/**
 * 路径的显示形式。`workDir` 是会话的工作目录（绝对路径）；没有时只做家目录的缩写。
 * - 在工作目录里面：去掉前缀（`src/api/orders.ts`）；就是工作目录本身时写 `.`；
 * - 在外面：绝对路径，家目录缩成 `~`；
 * - 本来就是相对路径（agent 给的就是相对的）：原样。
 */
export function displayPath(path: string, workDir?: string | null): DisplayPath {
  const full = path
  if (!path.startsWith('/')) return splitDisplay(path, full)
  const p = trimSlash(unalias(path))
  if (workDir && workDir.startsWith('/')) {
    const w = trimSlash(unalias(workDir))
    if (p === w) return { dir: '', name: '.', full }
    if (p.startsWith(`${w}/`)) return splitDisplay(p.slice(w.length + 1), full)
  }
  return splitDisplay(tildeHome(path.length > 1 ? path.replace(/\/+$/, '') : path), full)
}

/** 两个目录是不是同一个（审批卡片上「目录」和工作目录相同时不显示）。 */
export function sameDir(a: string, b: string | null | undefined): boolean {
  if (!b) return false
  return trimSlash(unalias(a)) === trimSlash(unalias(b))
}

/** 网址去掉协议（`https://`），工具行上显示用。 */
export function displayUrl(url: string): string {
  return url.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
}
