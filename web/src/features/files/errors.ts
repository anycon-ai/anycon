// 文件浏览的错误文案：节点离线、路径不存在、daemon 拒绝访问各有各的说法。
import type { TFunction } from 'i18next'
import { describeErrorIn } from '@/lib/errors'
import { unreachableText } from '@/lib/unreachable'
import { RpcCallError } from '@/transport/rpcClient'
import { FsDataError } from './api'

/** 链路没有就绪（节点离线、连不上 hub、请求没送到）。页面据此换成整块提示，原因看 `e.conn`。 */
export function isOfflineError(e: unknown): e is RpcCallError {
  return e instanceof RpcCallError && (e.kind === 'offline' || e.kind === 'undeliverable')
}

/** `fs.list` / `fs.read` 失败的一句话。daemon 的 `not_found` / `forbidden` / `invalid` 在这里有文件浏览自己的说法。 */
export function describeFsError(e: unknown, t: TFunction): string {
  if (e instanceof FsDataError) return t(`files.errors.${e.code}`)
  if (isOfflineError(e)) return unreachableText(t, e.conn, 'files.errors.offline')
  return describeErrorIn(e, t, 'files.errors')
}
