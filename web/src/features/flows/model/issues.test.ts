import { expect, it } from 'vitest'
import type { Flow, FlowCond, FlowIssue, FlowNode } from '@/protocol'
import i18n from '@/i18n'
import { issueTarget, issueText, missing, understood } from './issues'
import { sentence } from './sentence'

const f: Flow = { format: 1, name: '', roles: {}, body: [{ kind: 'check', id: 'a', title: 'Test', name: '' }] }
const cond: FlowCond = { all: [
  { ref: { step: 'a', field: 'result' }, op: 'eq', value: 'pass' },
  { ref: { step: 'b', field: 'n' }, op: 'ge', value: 0 },
] }
it('renders titles, check results, plain enum values, comparisons and conjunctions', () => {
  expect(sentence(i18n.getFixedT('en'), f, cond)).toBe('Test’s result is Passed and b’s n is at least 0')
  expect(sentence(i18n.getFixedT('zh'), f, cond)).toBe('Test 的 result 是 通过 并且 b 的 n 不小于 0')
  for (const [op, word] of [['ne', '不是'], ['lt', '小于'], ['le', '不大于'], ['gt', '大于']] as const) {
    expect(sentence(i18n.getFixedT('zh'), f, { all: [{ ref: { step: 'b', field: 'result' }, op, value: 'pass' }] })).toBe('b 的 result ' + word + ' pass')
  }
})
it.each(['title', 'prompt', 'role', 'retries', 'inputs', 'inputs[2].ref', 'inputs[2].label', 'outputs.?', 'outputs.list', 'note', 'of', 'options', 'options[1].value', 'options[1].label', 'name', 'question', 'values', 'max', 'over', 'body', 'until', 'until[0]', 'until[0].ref', 'until[0].op', 'branches', 'branches[1].title', 'branches[1].when', 'branches[1].when[0]', 'branches[1].when[0].ref', 'branches[1].when[0].op'])('preserves the exact field %s', field => {
  expect(issueTarget({ node: 'a', code: 'field', field })).toEqual({ row: 'step', id: 'a', path: field })
})
it('distinguishes roles and global issues, with a fallback for future codes', () => {
  expect(issueTarget({ field: 'roles.?.label', code: 'role' })).toEqual({ row: 'role', id: '?', path: 'label' })
  expect(issueTarget({ code: 'id', node: 'a' })).toEqual({ row: 'step', id: 'a', path: 'id' })
  expect(issueTarget({ code: 'empty', field: 'body' })).toEqual({ row: 'flow', path: 'body' })
  expect(issueText(i18n.t, { code: 'unknown' })).toContain('(unknown)')
})
it('recognizes unsupported wire values at any depth', () => {
  expect(understood(f, true)).toBe(true)
  expect(understood({ ...f, format: 2 }, true)).toBe(false)
  expect(understood({ ...f, warnings: [{ code: 'unknown' }], errors: [{ code: 'unsupported' }] }, true)).toBe(true)
  expect(understood({ ...f, body: [{ kind: 'choice', id: 'route', branches: [
    { when: { all: [{ op: 'unknown', ref: { step: 'a', field: 'result' }, value: 'pass' }] } },
  ] }] }, true)).toBe(false)
  for (const step of [{ kind: 'future' }, { kind: 'gate', form: 'future' }, { kind: 'agent', changes: 'future' },
    { kind: 'agent', outputs: { v: { type: 'future' } } }, { kind: 'loop', body: [], until: { all: [{ op: 'future' }] } }]) {
    expect(understood({ ...f, body: [{ kind: 'choice', id: 'c', branches: [], otherwise: [step as FlowNode] }] }, true)).toBe(false)
  }
})

it('knows parallel validation codes without a field and gates parallel definitions', () => {
  expect(issueText(i18n.getFixedT('zh'), { code: 'parallel_gate', node: 'a' })).toBe('并行的部分里不能等人：把这一步移到并行之前或之后')
  expect(issueTarget({ code: 'parallel_gate', node: 'a' })).toEqual({ row: 'step', id: 'a', path: '' })
  expect(issueText(i18n.getFixedT('zh'), { code: 'too_parallel' })).toBe('同时跑的步骤太多了（最多 16 个）')
  const p: Flow = { ...f, body: [{ kind: 'parallel', id: 'p', branches: [{ body: [] }, { body: [] }] }] }
  expect(understood(p, true)).toBe(true)
  expect(understood(p, false)).toBe(false)
})

it('tells empty required values apart from wrong ones by the issue field and the current value', () => {
  const flow: Flow = { format: 1, name: ' ', roles: { r: {} }, body: [
    { kind: 'agent', id: 'a', role: '', prompt: '', inputs: [{ ref: { step: '', field: '' } }, { ref: { step: 'x', field: 'y' } }] },
    { kind: 'agent', id: 'b', role: 'r', prompt: 'x'.repeat(9000) },
    { kind: 'check', id: 'c', name: '' },
    { kind: 'gate', id: 'g', form: 'question' },
    { kind: 'gate', id: 'v', form: 'review' },
    { kind: 'map', id: 'm', max: 1, over: { step: '', field: '' }, body: [] },
    { kind: 'loop', id: 'l', max: 3, until: { all: [{ ref: { step: '', field: '' }, op: 'eq', value: '' }] }, body: [{ kind: 'check', id: 'd', name: 'x' }] },
    { kind: 'choice', id: 'h', branches: [{ when: { all: [] } }], otherwise: [] },
    { kind: 'parallel', id: 'p', branches: [{ body: [] }, { body: [{ kind: 'check', id: 'e', name: 'x' }] }] },
  ] }
  const cases: [FlowIssue, string | undefined][] = [
    [{ code: 'field', field: 'name' }, 'name'],
    [{ node: 'a', code: 'field', field: 'prompt' }, 'prompt'],
    [{ node: 'a', code: 'role', field: 'role' }, 'role'],
    [{ node: 'a', code: 'ref', field: 'inputs[0].ref' }, 'input'],
    [{ node: 'a', code: 'ref', field: 'inputs[1].ref' }, undefined],
    [{ node: 'b', code: 'field', field: 'prompt' }, undefined],
    [{ node: 'c', code: 'field', field: 'name' }, 'check'],
    [{ node: 'g', code: 'field', field: 'note' }, 'question'],
    [{ node: 'v', code: 'gate_of', field: 'of' }, 'list'],
    [{ node: 'm', code: 'ref', field: 'over' }, 'list'],
    [{ node: 'm', code: 'empty', field: 'body' }, 'steps'],
    [{ node: 'l', code: 'ref', field: 'until[0].ref' }, 'condition'],
    [{ node: 'l', code: 'empty', field: 'body' }, undefined],
    [{ node: 'h', code: 'field', field: 'branches[0].when' }, 'condition'],
    [{ node: 'h', code: 'empty', field: 'branches' }, 'steps'],
    [{ node: 'p', code: 'empty', field: 'branches[0].body' }, 'steps'],
    [{ node: 'p', code: 'empty', field: 'branches[1].body' }, undefined],
    [{ node: 'gone', code: 'field', field: 'prompt' }, undefined],
    [{ code: 'too_parallel' }, undefined],
  ]
  for (const [issue, expected] of cases) expect([issue, missing(flow, issue)]).toEqual([issue, expected])
})
