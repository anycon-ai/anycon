//! 流程交付里 `check` 步骤的结果，以及它和运行 worktree 当前内容的关系（spec/web.md § 4.12）。只做计算，不读任何东西。
import type { Flow, FlowExec, SessionGitStatus } from '@/protocol'
import { rows, type Step } from '@/features/flows/model/outline'

export type CheckStep = Extract<Step, { kind: 'check' }>

export interface CheckRow {
  key: string
  step: CheckStep
  /** 在并行车道自己的 worktree 里跑的。 */
  lane: boolean
  /** 车道在并行 `map` 里的条目序号（从外到内）；别的行是空的。串行 `map` 的条目不分行。 */
  items: number[]
  /** 最近一条做完的执行；没有就是没有运行。 */
  exec?: FlowExec
  result?: 'pass' | 'fail'
  /** 和显示的这次在同一组 `map` 条目上、更早的执行里有几次没通过（循环的各轮算在一起）。 */
  failedBefore: number
  /** 这一行里别的 `map` 条目有几个最后一次检查没通过：显示的那次通过不代表它们通过。 */
  othersFailed: number
}

const resultOf = (exec: FlowExec): CheckRow['result'] => {
  const result = exec.status === 'ok' ? exec.outputs?.result : undefined
  return result === 'pass' || result === 'fail' ? result : undefined
}

type At = FlowExec['at']

/**
 * 这次执行所在的每一层 `map` 条目，在外层循环最近一轮里是不是还在。
 * 下一轮的列表可能变短：少掉的条目留下的执行说的是已经不在的东西。
 * 最近一轮只看这个 `map` 有执行记录的轮次：循环走到了别的分支时，上一次的结果仍然算数。
 */
function isCurrent(exec: FlowExec, execs: readonly FlowExec[], maps: ReadonlySet<string>): boolean {
  const rounds = (at: At, depth: number): number[] => at.slice(0, depth).filter((a) => !maps.has(a.node)).map((a) => a.index)
  const compare = (a: number[], b: number[]): number => {
    const i = a.findIndex((n, j) => n !== b[j])
    return i < 0 ? 0 : a[i]! - b[i]!
  }
  return exec.at.every((here, depth) => {
    if (!maps.has(here.node)) return true
    const peers = execs.filter((e) => e.at[depth]?.node === here.node && exec.at.slice(0, depth).every((a, j) => !maps.has(a.node) || e.at[j]?.index === a.index))
    const latest = peers.map((e) => rounds(e.at, depth)).reduce((a, b) => (compare(b, a) > 0 ? b : a))
    return peers.some((e) => e.at[depth]!.index === here.index && compare(rounds(e.at, depth), latest) === 0)
  })
}

/** 按定义里的顺序给每个 `check` 步骤一行；同一步在几条并行车道里跑过时，按并行分支或并行 `map` 的条目分行。 */
export function checkRows(flow: Flow, execs: readonly FlowExec[]): CheckRow[] {
  const all = rows(flow.body)
  const maps = new Set(all.filter((r) => r.step.kind === 'map').map((r) => r.step.id))
  const parallelMaps = new Set(all.filter((r) => r.step.kind === 'map' && (r.step.parallel ?? 1) > 1).map((r) => r.step.id))
  const finished = execs.filter((e) => (e.status === 'ok' || e.status === 'failed') && isCurrent(e, execs, maps)).sort((a, b) => a.seq - b.seq)
  const indexes = (exec: FlowExec, of: ReadonlySet<string>): number[] => exec.at.filter((a) => of.has(a.node)).map((a) => a.index)
  return all.flatMap(({ step }): CheckRow[] => {
    if (step.kind !== 'check') return []
    // 车道按它在并行 `map` 里的条目认，不按车道编号：循环的下一轮会换新的车道编号
    const groups = new Map<string, FlowExec[]>()
    for (const exec of finished) {
      if (exec.node !== step.id) continue
      const key = exec.lane == null ? 'main' : `lane:${indexes(exec, parallelMaps).join('.')}`
      const group = groups.get(key)
      if (group) group.push(exec)
      else groups.set(key, [exec])
    }
    if (groups.size === 0) return [{ key: step.id, step, lane: false, items: [], failedBefore: 0, othersFailed: 0 }]
    return [...groups].map(([key, group]) => {
      const exec = group.at(-1)!
      // 每组 `map` 条目最后一次执行
      const position = (e: FlowExec): string => indexes(e, maps).join('.')
      const last = new Map(group.map((e) => [position(e), e]))
      last.delete(position(exec))
      return {
        key: `${step.id}:${key}`,
        step,
        lane: exec.lane != null,
        items: exec.lane == null ? [] : indexes(exec, parallelMaps),
        exec,
        result: resultOf(exec),
        failedBefore: group.slice(0, -1).filter((e) => position(e) === position(exec) && resultOf(e) !== 'pass').length,
        othersFailed: [...last.values()].filter((e) => resultOf(e) !== 'pass').length,
      }
    })
  })
}

/** 当前内容读不到的原因。 */
export type GitUnavailable = 'reading' | 'offline' | 'resolving' | 'noSession' | 'working' | 'unreadable'

export type CurrentGit = { git: SessionGitStatus } | { unavailable: GitUnavailable }

export type Coverage =
  | { state: 'covers' }
  | { state: 'changed'; commit: boolean; uncommitted: boolean }
  | { state: 'unconfirmed'; reason: GitUnavailable | 'lane' | 'noResult' | 'noSha' }
  | { state: 'notRun' }

export function coverage(row: CheckRow, current: CurrentGit): Coverage {
  if (!row.exec) return { state: 'notRun' }
  // 车道里的通过只说明那条车道的分支，不说明合并之后的结果
  if (row.lane) return { state: 'unconfirmed', reason: 'lane' }
  if (!row.result) return { state: 'unconfirmed', reason: 'noResult' }
  if (!row.exec.input_sha) return { state: 'unconfirmed', reason: 'noSha' }
  if ('unavailable' in current) return { state: 'unconfirmed', reason: current.unavailable }
  const { git } = current
  if (!git.head_sha) return { state: 'unconfirmed', reason: 'unreadable' }
  const commit = git.head_sha !== row.exec.input_sha
  const uncommitted = git.uncommitted > 0 || git.conflicts > 0 || git.merging === true
  return commit || uncommitted ? { state: 'changed', commit, uncommitted } : { state: 'covers' }
}
