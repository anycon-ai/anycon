// 「返工」（spec/web.md § 17.3，daemon.md § 30.6「返工」）的纯逻辑：发给 agent 的那一段、长度限制、节点拒绝时的说法。
import type { TFunction } from 'i18next'
import type { AgentInfo, Flow, FlowRunGetResult } from '@/protocol'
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

/** 返工时一个角色预填什么。 */
export interface RolePrefill {
  /** 上一次用的 agent；这会儿不可用时没有（角色照普通开始的缺省选）。 */
  agent?: string
  /** 沿用的上一次的模型；没有时（那次没记、现在不提供、agent 不可用）和普通开始一样选。 */
  model?: string
  /** 上一次用、这会儿不可用的 agent。 */
  missingAgent?: string
  /** 上一次用、这个 agent 现在不提供的模型。 */
  missingModel?: string
}

export interface ReworkPrefill {
  /** 只有定义没改过、上一次运行里有的角色。 */
  roles: Record<string, RolePrefill>
  maxDispatches?: number
  /** 角色上面那一行说哪一句：全部 / 只有各角色 / 只有派发上限 / 只填了一部分；什么都没填时没有。 */
  notice?: 'all' | 'roles' | 'limit' | 'some'
}

/** agent 现在能不能用这个模型。 */
export const offersModel = (agent: AgentInfo, model: string): boolean => agent.allow_custom_model === true || (agent.models ?? []).some((m) => m.id === model)

const same = (a: string | null | undefined, b: string | null | undefined): boolean => (a ?? null) === (b ?? null)

/**
 * 返工对话框按上一次运行预填的值（spec/web.md § 17.3）。只在对话框里选的还是那个流程时有；流程在那次运行之后改过的地方以现在的定义为准
 * （和运行里存的定义快照比：角色的 `agent`、`model`、`differ_from`，以及派发上限）。`ready` 是这会儿可用的 agent。
 */
export function reworkPrefill(detail: Pick<FlowRunGetResult, 'run' | 'flow'>, flow: Flow, flowId: string, ready: readonly AgentInfo[]): ReworkPrefill | undefined {
  const { run, flow: snapshot } = detail
  if (flowId !== run.flow_id) return undefined
  const roles: Record<string, RolePrefill> = {}
  for (const [name, role] of Object.entries(flow.roles)) {
    const before = snapshot.roles[name]
    const used = run.roles[name]
    if (!before || !used || !same(role.agent, before.agent) || !same(role.model, before.model) || !same(role.differ_from, before.differ_from)) continue
    const agent = ready.find((a) => a.id === used.agent)
    if (!agent) {
      roles[name] = { missingAgent: used.agent }
      continue
    }
    const model = used.model
    if (!model) roles[name] = { agent: agent.id }
    else roles[name] = offersModel(agent, model) ? { agent: agent.id, model } : { agent: agent.id, missingModel: model }
  }
  const bound = flow.bounds?.max_dispatches
  const maxDispatches = bound !== undefined && bound === snapshot.bounds?.max_dispatches ? run.limits.max_dispatches : undefined
  const names = Object.keys(flow.roles)
  const whole = names.length > 0 && names.every((name) => roles[name]?.agent !== undefined && roles[name]?.missingModel === undefined)
  const any = names.some((name) => roles[name]?.agent !== undefined)
  const notice = whole ? (maxDispatches !== undefined ? 'all' : 'roles') : any ? 'some' : maxDispatches !== undefined ? 'limit' : undefined
  return { roles, maxDispatches, notice }
}
