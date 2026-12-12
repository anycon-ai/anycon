import { expect, it } from 'vitest'
import type { AgentInfo, MirrorLink } from '@/protocol'
import { mockAgent } from '@/test/factories'
import { agentKind, defaultRoleAgent, needsApproval, quotaHints, roleMode } from './roleAgent'

const local = (id: string): AgentInfo => mockAgent({ id, label: id })
const mirrored = (id: string, node = 'm1'): AgentInfo => mockAgent({ id: `${id}@${node}`, label: id, host: { node_id: node, name: `Node ${node}` } })
const pick = (ready: AgentInfo[], other?: AgentInfo) => defaultRoleAgent(ready, other)?.id

it('picks the same default as the node: local first, with differ_from preferring another kind', () => {
  const claude = local('claude-code')
  const codex = local('codex')
  const mClaude = mirrored('claude-code')
  const mGemini = mirrored('gemini')
  const table: { name: string; ready: AgentInfo[]; other?: AgentInfo; want: string | undefined }[] = [
    { name: 'only local agents, no differ_from', ready: [codex, claude], want: 'claude-code' },
    { name: 'only local agents, differ_from another kind', ready: [claude, codex], other: claude, want: 'codex' },
    { name: 'no local agent, first mirrored by id', ready: [mGemini, mClaude], want: 'claude-code@m1' },
    { name: 'local is preferred over a mirrored one', ready: [mClaude, codex], want: 'codex' },
    { name: 'differ_from with a local other kind', ready: [mGemini, claude, codex], other: claude, want: 'codex' },
    { name: 'differ_from with only a mirrored other kind', ready: [claude, mClaude, mGemini], other: claude, want: 'gemini@m1' },
    { name: 'differ_from with only the same kind mirrored', ready: [claude, mClaude], other: claude, want: 'claude-code@m1' },
    { name: 'the other is mirrored and a local of that kind exists', ready: [claude, mClaude], other: mClaude, want: 'claude-code' },
    { name: 'a single agent', ready: [claude], other: claude, want: 'claude-code' },
    { name: 'no agent', ready: [], want: undefined },
  ]
  for (const row of table) expect(pick(row.ready, row.other), row.name).toBe(row.want)
})

it('takes the kind of a mirrored agent from the part before @', () => {
  expect(agentKind(mirrored('codex'))).toBe('codex')
  expect(agentKind(local('codex'))).toBe('codex')
})

it('computes the mode a role will use: first unattended non-dangerous mode, else the default', () => {
  const modes = (list: NonNullable<AgentInfo['modes']>) => mockAgent({ modes: list, host: { node_id: 'm', name: 'M' } })
  expect(roleMode(modes([{ id: 'ask', label: 'Ask', default: true, risk: 'normal' }]))).toBe('ask')
  expect(roleMode(modes([{ id: 'ask', label: 'Ask', default: true, risk: 'normal' }, { id: 'auto', label: 'Auto', unattended: true, risk: 'normal' }]))).toBe('auto')
  expect(roleMode(modes([{ id: 'ask', label: 'Ask', default: true, risk: 'normal' }, { id: 'yolo', label: 'Yolo', unattended: true, risk: 'dangerous' }]))).toBe('ask')
  expect(needsApproval(modes([{ id: 'auto', label: 'Auto', unattended: true, risk: 'normal' }]))).toBe(false)
  expect(needsApproval(modes([{ id: 'ask', label: 'Ask', default: true, risk: 'normal' }]))).toBe(true)
  expect(needsApproval(mockAgent())).toBe(false)
})

it('builds one quota hint per mirrored node from the last read status', () => {
  const link = (node_id: string, remaining_turns?: number): MirrorLink => ({
    node_id, name: node_id, fingerprint: '', online: true, paired_ms: 0,
    ...(remaining_turns === undefined ? {} : { status: { agents: [], enabled: true, name: node_id, paused: false, remaining_runs: 1, remaining_turns } }),
  })
  const used = [mirrored('a', 'm1'), mirrored('b', 'm1'), mirrored('c', 'm2'), mirrored('d', 'm3'), local('x')]
  expect(quotaHints(used, [link('m1', 10), link('m2', 100), link('m3')], 50)).toEqual([
    { nodeId: 'm1', name: 'Node m1', remaining: 10, short: true },
    { nodeId: 'm2', name: 'Node m2', remaining: 100, short: false },
  ])
})
