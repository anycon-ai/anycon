import { expect, it } from 'vitest'
import type { FlowPause } from '@/protocol'
import i18n from '@/i18n'
import { builtinFlow, flowRun, mockAgent } from '@/test/factories'
import { pauseNodeName, pauseText } from './labels'

const time = (ms: number) => `T${ms}`
const pause = (detail: string, resume_at_ms?: number): FlowPause => ({ reason: 'agent_unavailable', node: 'build', detail, ...(resume_at_ms === undefined ? {} : { resume_at_ms }) })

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
    const named = pauseText(t, row.pause, 'Mac', time)
    const anonymous = pauseText(t, row.pause, undefined, time)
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
    const text = pauseText(t, base, 'Mac', time)
    expect(text).toEqual({ label: t('todos.history.flow.reason.agent_unavailable') })
    expect(pauseText(t, base, undefined, time)).toEqual(text)
  }
})

it('uses the plain reason phrase for the other pause reasons and has no hint', () => {
  const t = i18n.getFixedT('en')
  expect(pauseText(t, { reason: 'limit' }, 'Mac', time)).toEqual({ label: 'the dispatch limit was reached' })
})

it('finds the node name from the paused step\'s role agent, and gives up when it cannot', () => {
  const flow = builtinFlow()
  const run = flowRun({ status: 'paused', pause: pause('offline'), roles: { coder: { agent: 'claude@m1', mode: 'default', no_push: true } } })
  const agents = [mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })]
  expect(pauseNodeName(run, flow, agents)).toBe('Mac')
  expect(pauseNodeName(run, undefined, agents)).toBeUndefined()
  expect(pauseNodeName(run, flow, [])).toBeUndefined()
  expect(pauseNodeName({ ...run, pause: { ...pause('offline'), node: 'plan' } }, flow, agents)).toBeUndefined()
})
