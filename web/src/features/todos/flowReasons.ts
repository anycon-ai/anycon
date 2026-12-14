// 「经过」里 `flow_waiting.reason` 这个版本认得的暂停原因（`gate` 另算）。
// `user` 和 `unknown` 不会出现在事件里（daemon 不记人自己的暂停，也不产生 `unknown`），所以不在这里；
// 用 Record 让协议里的 `FlowPauseReason` 新增取值时 `tsc` 在这里报错，文案 key 的齐全由 i18n 测试保证。
import type { FlowPauseReason } from '@/protocol'

export const FLOW_REASONS: Record<Exclude<FlowPauseReason, 'user' | 'unknown'>, true> = {
  merge_conflict: true,
  limit: true,
  deadline: true,
  budget: true,
  loop_max: true,
  no_progress: true,
  error: true,
  bad_output: true,
  stuck: true,
  taken_over: true,
  usage_limit: true,
  git_state: true,
  worktree: true,
  check: true,
  judge: true,
  agent_unavailable: true,
  node_unavailable: true,
}

export const isKnownFlowReason = (reason: string): reason is keyof typeof FLOW_REASONS => Object.hasOwn(FLOW_REASONS, reason)
