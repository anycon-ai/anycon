// 判断后端管理（node.set_judge_backend / delete_judge_backend）的纯逻辑：哪些 agent 能当后端、后端名字、参数的本地检查。
// 校验的最终裁判是 daemon；这里的检查只是少跑一趟，名字和 https 这类一眼能看出来的问题。
import type { AgentInfo, JudgeBackendInfo, JudgeInfo, NodeInfo } from '@/protocol'
import { parseDurationMs } from './limits'

/** 判断后端的 slot：`judge.<slot>` 选哪个后端。 */
export const JUDGE_SLOTS = ['triage', 'extract', 'advisor', 'flow'] as const
export type JudgeSlot = (typeof JUDGE_SLOTS)[number]

/** 后端名的规则：1–40 个字符，`[A-Za-z0-9_-]`。 */
export const BACKEND_NAME_RE = /^[A-Za-z0-9_-]{1,40}$/

/** 节点支持在 Web UI 里管理判断后端（旧 daemon 没有这个能力：后端只能写在 config.toml 里）。 */
export const canManageJudge = (info: NodeInfo | undefined | null): boolean => info?.capabilities.judge_backends === true

/** 支持「单次、不带工具」调用的 agent：只有这些能当 `kind = agent` 的后端。 */
export const oneshotAgents = (agents: readonly AgentInfo[]): AgentInfo[] => agents.filter((a) => a.capabilities?.oneshot === true)

/** 能马上用的：支持单次调用，并且已安装、已登录（`ready`）。 */
export const readyOneshotAgents = (agents: readonly AgentInfo[]): AgentInfo[] => oneshotAgents(agents).filter((a) => a.status === 'ready')

/** 从 agent id 起一个后端名：只留合法字符，截到 40 个字符，和已有的重名就加 `-2`、`-3`…。 */
export function backendNameFor(agentId: string, taken: readonly string[]): string {
  const base = (agentId.replace(/[^A-Za-z0-9_-]/g, '-').replace(/^-+|-+$/g, '') || 'agent').slice(0, 36)
  if (!taken.includes(base)) return base
  for (let n = 2; ; n++) {
    const name = `${base}-${n}`
    if (!taken.includes(name)) return name
  }
}

/** 哪些 slot 选了这个后端。 */
export function slotsUsing(judge: JudgeInfo | null | undefined, name: string): JudgeSlot[] {
  return JUDGE_SLOTS.filter((s) => judge?.[s] === name)
}

/** 后端能不能在这里改 / 删：daemon 明确说 `remote_editable` 才行（旧 daemon 不给，读作不行）。 */
export const isRemoteEditable = (b: JudgeBackendInfo): boolean => b.remote_editable === true

/** 本地能判断的后端表单问题（字段名 → 原因），和 daemon 的 `data.field` / `data.reason` 对应。 */
export interface BackendDraft {
  name: string
  kind: 'agent' | 'api'
  agent: string
  model: string
  timeout: string
  format: 'anthropic' | 'openai'
  baseUrl: string
  apiKey: string
  maxOutputTokens: string
  effort: string
}

export function backendProblems(d: BackendDraft, creating: boolean): Record<string, string> {
  const out: Record<string, string> = {}
  if (creating && !BACKEND_NAME_RE.test(d.name)) out.name = 'format'
  if (d.timeout.trim()) {
    const ms = parseDurationMs(d.timeout)
    if (ms === null || ms < 10_000 || ms > 3_600_000) out.timeout = 'range'
  }
  if (d.kind === 'agent') {
    if (!d.agent) out.agent = 'required'
  } else {
    if (!d.model.trim()) out.model = 'required'
    if (d.baseUrl.trim() && !/^https:\/\//i.test(d.baseUrl.trim())) out.base_url = 'https_required'
    if (creating && !d.apiKey.trim()) out.api_key = 'empty'
    if (d.maxOutputTokens.trim() && !/^[1-9]\d*$/.test(d.maxOutputTokens.trim())) out.max_output_tokens = 'format'
  }
  return out
}
