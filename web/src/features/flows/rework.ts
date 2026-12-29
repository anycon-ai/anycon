// 「返工」（spec/web.md § 17.3，daemon.md § 30.6「返工」）的纯逻辑：发给 agent 的那一段、长度限制、节点拒绝时的说法。
import type { TFunction } from 'i18next'
import { utf8Bytes } from '@/features/todos/validate'
import { RpcCallError } from '@/transport/rpcClient'

/**
 * daemon 在要改什么前面加的那一行（`crates/daemon/src/flows/compose.rs` 的 `rework_segment`），逐字相同：不翻译，
 * 测试读那个文件核对。用户开始之前要能读到发给 agent 的原文（ADR-90）。
 */
export const REWORK_LABEL = "Requested changes (written by the user after reviewing the previous result; this run's branch starts from that result):"

/** `rework.note` 的上限，按原文的 UTF-8 字节。 */
export const REWORK_NOTE_MAX_BYTES = 4096
/** 一项最多开几次流程运行。 */
export const MAX_RUNS_PER_TODO = 20

/** Rust 的 `trim_end` 去掉的是 Unicode `White_Space`；JS 的 `trimEnd` 范围不同（`U+0085`、`U+FEFF`）。 */
const trimNoteEnd = (note: string): string => note.replace(/\p{White_Space}+$/u, '')

export const reworkSegment = (note: string): string => `${REWORK_LABEL}\n${trimNoteEnd(note)}`

export const noteRemaining = (note: string): number => REWORK_NOTE_MAX_BYTES - utf8Bytes(note)

export const noteSendable = (note: string): boolean => trimNoteEnd(note) !== '' && noteRemaining(note) >= 0

/** 提交号只认完整的：`rework.sha` 不接受缩写。 */
export const isFullSha = (sha: string): boolean => /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(sha)

export const shortSha = (sha: string): string => sha.slice(0, 12)

/** 返工特有的拒绝各有一句话；别的原因返回 `undefined`，照普通开始的说法。 */
export function reworkError(cause: unknown, t: TFunction): string | undefined {
  if (!(cause instanceof RpcCallError) || cause.kind !== 'rpc') return undefined
  const { field, reason } = cause
  if (field === 'rework.sha') {
    if (reason === 'moved') return t('flows.rework.error.moved')
    if (reason === 'dirty') return t('flows.rework.error.dirty')
    if (reason === 'gone') return t('flows.rework.error.gone')
    if (reason === 'worktree') return t('flows.rework.error.worktree')
  }
  if (field === 'rework.run_id') {
    if (reason === 'not_found') return t('flows.rework.error.notFound')
    if (reason === 'not_done') return t('flows.rework.error.notDone')
  }
  if (field === 'rework.note') {
    if (reason === 'empty') return t('flows.rework.error.empty')
    if (reason === 'too_long') return t('flows.rework.error.tooLong')
  }
  if (cause.code === 'busy' && reason === 'flow_run') return t('flows.rework.error.busy')
  if (reason === 'run_active') return t('flows.rework.error.runActive')
  if (reason === 'too_many_runs') return t('flows.rework.error.tooManyRuns')
  return undefined
}
