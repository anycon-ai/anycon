import { expect, it } from 'vitest'
import type { FlowPause } from '@/protocol'
import i18n from '@/i18n'
import { builtinFlow, mockAgent } from '@/test/factories'
import { pauseText } from './labels'

const time = (ms: number) => `T${ms}`
const pause = (detail: string, resume_at_ms?: number): FlowPause => ({ reason: 'agent_unavailable', node: 'build', detail, ...(resume_at_ms === undefined ? {} : { resume_at_ms }) })
const flow = builtinFlow()
const roles = { coder: { agent: 'claude@m1', mode: 'auto', no_push: true } }
const agent = mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })
const context = { flow, roles, agents: [agent] }
const invalidSettings: FlowPause = { reason: 'error', detail: 'invalid_settings', node: 'build' }

// 嵌进「流程停下来了：…」之后要读成一句通顺的话，说明单独成句。
const CASES = [
  {
    name: 'waiting (not_ready)', pause: pause('not_ready'),
    en: { with: 'the agent on Mac is not available', without: 'the agent on the other node is not available',
      hintWith: 'Waiting for the agent on Mac to become available. The run normally continues by itself when it does; you can also resume it.',
      hintWithout: 'Waiting for the agent on the other node to become available. The run normally continues by itself when it does; you can also resume it.' },
    zh: { with: 'Mac 上的 agent 现在不可用', without: '另一个节点上的 agent 现在不可用',
      hintWith: '在等 Mac 上的 agent 可用，通常可用了会自己接着跑，也可以手动恢复。', hintWithout: '在等另一个节点上的 agent 可用，通常可用了会自己接着跑，也可以手动恢复。' },
  },
  {
    name: 'waiting (offline)', pause: pause('offline'),
    en: { with: 'the agent on Mac is not available', without: 'the agent on the other node is not available',
      hintWith: 'Waiting for the agent on Mac to become available. The run normally continues by itself when it does; you can also resume it.',
      hintWithout: 'Waiting for the agent on the other node to become available. The run normally continues by itself when it does; you can also resume it.' },
    zh: { with: 'Mac 上的 agent 现在不可用', without: '另一个节点上的 agent 现在不可用',
      hintWith: '在等 Mac 上的 agent 可用，通常可用了会自己接着跑，也可以手动恢复。', hintWithout: '在等另一个节点上的 agent 可用，通常可用了会自己接着跑，也可以手动恢复。' },
  },
  {
    name: 'refused with a retry time', pause: pause('refused', 5),
    en: { with: 'Mac refused this step', without: 'the other node refused this step',
      hintWith: 'Mac refused this step (scope, capacity or quota). It will be tried again at T5.',
      hintWithout: 'The other node refused this step (scope, capacity or quota). It will be tried again at T5.' },
    zh: { with: 'Mac 拒绝了这一步', without: '另一个节点拒绝了这一步',
      hintWith: 'Mac 拒绝了这一步（范围、名额或额度），T5 会自动再试。', hintWithout: '另一个节点拒绝了这一步（范围、名额或额度），T5 会自动再试。' },
  },
  {
    name: 'refused without a retry time', pause: pause('refused'),
    en: { with: 'Mac refused this step', without: 'the other node refused this step',
      hintWith: 'Mac refused this step (scope, capacity or quota). Resume the run when that is sorted out.',
      hintWithout: 'The other node refused this step (scope, capacity or quota). Resume the run when that is sorted out.' },
    zh: { with: 'Mac 拒绝了这一步', without: '另一个节点拒绝了这一步',
      hintWith: 'Mac 拒绝了这一步（范围、名额或额度）。处理好之后恢复运行。', hintWithout: '另一个节点拒绝了这一步（范围、名额或额度）。处理好之后恢复运行。' },
  },
]

it.each(CASES)('reads as one sentence in both languages: $name', (row) => {
  for (const lang of ['en', 'zh'] as const) {
    const t = i18n.getFixedT(lang)
    const want = row[lang]
    const named = pauseText(t, row.pause, time, context)
    const anonymous = pauseText(t, row.pause, time)
    expect(named, lang).toEqual({ label: want.with, hint: want.hintWith })
    expect(anonymous, lang).toEqual({ label: want.without, hint: want.hintWithout })
    // 嵌进暂停原因的句式
    const composed = t('todos.history.flow.waiting', { reason: named.label })
    expect(composed).toBe(lang === 'en' ? `The flow stopped: ${want.with}` : `流程停下来了：${want.with}`)
    // 小写短语不带句号；整句说明以句号结尾
    expect(named.label).not.toMatch(/[.。]$/)
    expect(named.hint).toMatch(lang === 'en' ? /\.$/ : /。$/)
  }
})

it.each([['an unknown detail', 'something_new'], ['a missing detail', undefined]])('gives %s only the plain reason, with no promise', (_name, detail) => {
  const base: FlowPause = { reason: 'agent_unavailable', node: 'build', ...(detail === undefined ? {} : { detail }) }
  for (const lang of ['en', 'zh'] as const) {
    const t = i18n.getFixedT(lang)
    const text = pauseText(t, base, time, context)
    expect(text).toEqual({ label: t('todos.history.flow.reason.agent_unavailable') })
    expect(pauseText(t, base, time)).toEqual(text)
  }
})

it('uses the plain reason phrase for the other pause reasons and has no hint', () => {
  const t = i18n.getFixedT('en')
  expect(pauseText(t, { reason: 'limit' }, time, context)).toEqual({ label: 'the dispatch limit was reached' })
})

it.each([
  ['en', "The agent on Mac can't use Auto mode right now because trust in that node's reviewer is off or that node no longer provides a reviewer. Turn trust back on in this node's Mirror settings, then resume the run.", "This agent can't use Auto mode right now because trust in the other node's reviewer is off or that node no longer provides a reviewer. Turn trust back on in this node's Mirror settings, then resume the run."],
  ['zh', 'Mac 上的 agent 现在不能用「自动」模式：对那个节点上审查器的信任被关掉了，或者它不再提供审查器。在这台节点的设置「镜像」里重新打开信任，再恢复运行。', '这个 agent 现在不能用「自动」模式：对另一个节点上审查器的信任被关掉了，或者它不再提供审查器。在这台节点的设置「镜像」里重新打开信任，再恢复运行。'],
])('explains unavailable Auto mode in %s and keeps the error label', (lang, named, anonymous) => {
  const t = i18n.getFixedT(lang)
  const label = t('todos.history.flow.reason.error')
  const withName = { ...context, agents: [{ ...agent, host: { node_id: 'm1', name: '\u202eMac\n' } }] }
  expect(pauseText(t, invalidSettings, time, withName)).toEqual({ label, hint: named })
  for (const host of [undefined, { node_id: 'm1', name: '\n\u202e' }]) {
    expect(pauseText(t, invalidSettings, time, { ...context, agents: [{ ...agent, host }] })).toEqual({ label, hint: anonymous })
  }
})

it.each([
  { name: 'local agent', context: { ...context, roles: { coder: { ...roles.coder, agent: 'claude' } }, agents: [mockAgent({ id: 'claude' })] } },
  { name: 'role uses another mode', context: { ...context, roles: { coder: { ...roles.coder, mode: 'default' } } } },
  { name: 'agent still has Auto', context: { ...context, agents: [mockAgent({ ...agent, modes: [{ id: 'auto', label: 'Auto', risk: 'normal' }] })] } },
  { name: 'agent is missing', context: { ...context, agents: [mockAgent()] } },
  { name: 'agent list is not loaded', context: { ...context, agents: undefined } },
  { name: 'flow snapshot is not loaded', context: { ...context, flow: undefined } },
  { name: 'step role is missing', pause: { ...invalidSettings, node: 'plan' }, context },
  { name: 'other detail', pause: { ...invalidSettings, detail: 'agent_error' }, context },
  { name: 'other reason', pause: { ...invalidSettings, reason: 'limit' } satisfies FlowPause, context },
])('keeps the plain pause label when $name', ({ pause = invalidSettings, context }) => {
  const t = i18n.getFixedT('en')
  expect(pauseText(t, pause, time, context)).toEqual(pauseText(t, pause, time))
})

it('identifies the mirror inside both a choice branch and its fallback', () => {
  const nested = builtinFlow({ body: [{ kind: 'choice', id: 'route', branches: [{ when: { all: [] }, body: [
    { kind: 'agent', id: 'build', role: 'coder', prompt: 'Build' },
  ] }], otherwise: [{ kind: 'agent', id: 'review', role: 'coder', prompt: 'Review' }] }] })
  const t = i18n.getFixedT('en')
  for (const node of ['build', 'review']) {
    expect(pauseText(t, { ...pause('offline'), node }, time, { ...context, flow: nested }).label).toContain('Mac')
    expect(pauseText(t, { ...invalidSettings, node }, time, { ...context, flow: nested }).hint).toContain('Mac')
  }
})
