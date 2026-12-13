import { fireEvent, render, screen, within } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import type { FlowLane, FlowNode, FlowRun, FlowExec, FlowMergeHow } from '@/protocol'
import { builtinFlow, flowExec, flowRun } from '@/test/factories'
import { RunOutline } from './RunOutline'

vi.mock('@tanstack/react-router', async orig => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn()))
const agent = (id: string): FlowNode => ({ kind: 'agent', id, role: 'writer', prompt: '' })
const parallel: FlowNode = { kind: 'parallel', id: 'p', title: 'Together', branches: [{ title: 'UI', body: [agent('web')] }, { body: [agent('daemon')] }] }
const flow = builtinFlow({ id: 'mine', body: [parallel], roles: { writer: {} } })
const lane = (patch: Partial<FlowLane> = {}): FlowLane => ({ no: 1, node: 'p', at: [], index: 1, fork_sha: 'a', status: 'running', ...patch })
function show(run: FlowRun, execs: FlowExec[] = []) {
  return render(<RunOutline flow={flow} run={run} execs={execs} nodeParam="nnnnnnnn" />)
}
const part = () => screen.getByText('Part: UI').parentElement!

it.each([
  [undefined, undefined, 'Waiting for a slot'],
  ['running', 'capacity', 'Waiting for a slot'],
  ['running', undefined, 'Working'],
  ['done', undefined, 'Done, waiting to merge'],
  ['merging', undefined, 'Merging'],
  ['conflict', undefined, 'Has conflicts'],
  ['unknown', undefined, 'A status this version does not understand'],
] as const)('shows status %s with hold %s', (status, hold, text) => {
  show(flowRun({ lanes: status ? [lane({ status, hold })] : undefined }))
  expect(part()).toHaveTextContent(text)
})

it.each([
  ['clean', 'Merged', 'Merged cleanly'], ['agent', 'Merged', 'Resolved by an agent'],
  ['human', 'Merged', 'Resolved by you'], ['dropped', 'Dropped', 'Dropped'],
  ['unknown', 'A status this version does not understand', 'A status this version does not understand'],
] satisfies [FlowMergeHow, string, string][])('shows %s merge results and inferred final status', (how, status, result) => {
  show(flowRun(), [flowExec({ node: 'p', status: 'ok', merge: { index: 1, lane: 1, how }, session_id: how === 'agent' ? 'sess_resolve' : undefined })])
  expect(part()).toHaveTextContent(status)
  const row = screen.getByText('Merge').closest('li')!
  expect(row).toHaveTextContent(result)
  if (how === 'agent') expect(within(row).getByRole('link', { name: 'Open session' })).toHaveAttribute('href', '/n/nnnnnnnn/s/sess_resolve')
})

it('marks every running step when multiple parts run at once', () => {
  const { container } = show(flowRun({ lanes: [lane(), lane({ no: 2, index: 2 })] }), [
    flowExec({ node: 'web', lane: 1 }), flowExec({ seq: 2, node: 'daemon', lane: 2 }),
  ])
  const current = [...container.querySelectorAll('[aria-current="step"]')]
  expect(current).toHaveLength(2)
  expect(current.every(e => e.textContent?.includes('Running'))).toBe(true)
})

it('shows conflicts as untrusted plain paths, truncating after twenty', () => {
  const paths = ['<img src=x onerror=alert(1)>', ...Array.from({ length: 24 }, (_, i) => `src/file${i}`)]
  const { container } = show(flowRun({ lanes: [lane({ status: 'conflict' })] }), [flowExec({ node: 'p', status: 'failed', merge: { index: 1, lane: 1, conflicts: paths } })])
  fireEvent.click(screen.getByText('Files with conflicts'))
  const files = screen.getByRole('list', { name: 'Files with conflicts' })
  expect(within(files).getAllByRole('listitem')).toHaveLength(20)
  expect(files).toHaveTextContent(paths[0]!)
  expect(files).not.toHaveTextContent('src/file19')
  expect(screen.getByText('5 more')).toBeVisible()
  expect(container.querySelector('img,script')).toBeNull()
})

it('shows a completed part without manufacturing a merge execution when no commits were made', () => {
  show(flowRun({ status: 'done' }), [flowExec({ node: 'web', lane: 1, status: 'ok' })])
  expect(part()).toHaveTextContent('Merged')
  expect(screen.queryByText('Merge')).toBeNull()
})

it('renders each parallel map item separately, including items waiting to start', () => {
  const map: FlowNode = { kind: 'map', id: 'each', title: 'Items', parallel: 2, max: 4, over: { step: 'list', field: 'items' }, body: [agent('work')] }
  const snapshot = builtinFlow({ id: 'mine', body: [map] })
  const at = (index: number) => [{ node: 'each', index }]
  const execs = [
    flowExec({ node: 'list', status: 'ok', outputs: { items: [{ title: 'a' }, { title: 'b' }, { title: 'c' }] } }),
    flowExec({ seq: 2, node: 'work', lane: 1, at: at(1), status: 'ok' }),
    flowExec({ seq: 3, node: 'each', at: at(1), status: 'ok', merge: { index: 1, lane: 1, how: 'clean' } }),
    flowExec({ seq: 4, node: 'work', lane: 2, at: at(2) }),
  ]
  render(<RunOutline flow={snapshot} execs={execs} run={flowRun({ lanes: [lane({ node: 'each', no: 2, index: 2, at: at(2) })] })} nodeParam="nnnnnnnn" />)
  const item = (n: number) => screen.getAllByText(`Item ${n}`).find(e => e.parentElement?.tagName === 'P')!.parentElement!.parentElement!
  expect(item(1)).toHaveTextContent('Merged cleanly')
  expect(item(2)).toHaveTextContent('Working')
  expect(item(2).querySelectorAll('[aria-current="step"]')).toHaveLength(1)
  expect(item(3)).toHaveTextContent('Waiting for a slot')
  expect(item(3)).toHaveTextContent('Not started')
  expect(item(3)).not.toHaveTextContent('Merge')
})

it('uses the containing loop position when a parallel part contains another loop', () => {
  const nested: FlowNode = { kind: 'loop', id: 'outer', max: 3, until: { all: [] }, body: [
    { kind: 'parallel', id: 'p', branches: [{ title: 'UI', body: [{ kind: 'loop', id: 'inner', max: 2, until: { all: [] }, body: [agent('web')] }] }, { body: [] }] },
  ] }
  render(<RunOutline flow={builtinFlow({ body: [nested] })} run={flowRun({ lanes: [lane({ at: [{ node: 'outer', index: 2 }] })] })} execs={[
    flowExec({ node: 'web', at: [{ node: 'outer', index: 2 }, { node: 'inner', index: 1 }], lane: 1 }),
  ]} nodeParam="n" />)
  expect(part()).toHaveTextContent('Working')
})

it('keeps the parallel map body visible while its source list is still being produced', () => {
  const map: FlowNode = { kind: 'map', id: 'each', parallel: 2, max: 5, over: { step: 'list', field: 'items' }, body: [agent('work')] }
  render(<RunOutline flow={builtinFlow({ id: 'mine', body: [agent('list'), map] })} run={flowRun()} execs={[flowExec({ node: 'list' })]} nodeParam="n" />)
  const body = screen.getByText('work').closest('li')!
  expect(body).toHaveTextContent('Not started')
  expect(screen.queryByText('Item 1')).toBeNull()
})

it.each(['done', 'cancelled'] as const)('marks parallel parts in an untaken choice branch as not started when the run is %s', status => {
  const choice: FlowNode = { kind: 'choice', id: 'route', branches: [
    { title: 'Selected', when: { all: [] }, body: [agent('selected')] },
    { title: 'Skipped', when: { all: [] }, body: [parallel] },
  ] }
  render(<RunOutline flow={builtinFlow({ body: [choice] })} run={flowRun({ status })} execs={[
    flowExec({ node: 'route', branch: 1, status: 'ok' }), flowExec({ seq: 2, node: 'selected', status: 'ok' }),
  ]} nodeParam="n" />)
  expect(part()).toHaveTextContent('Not started')
  expect(screen.getByText('Part 2').parentElement).toHaveTextContent('Not started')
  expect(screen.queryByText('Merged')).toBeNull()
})

it.each([true, false])('keeps all loop items and uses each item’s most recent round for status (active parts = %s)', active => {
  const map: FlowNode = { kind: 'map', id: 'each', title: 'Items', parallel: 2, max: 5, over: { step: 'list', field: 'items' }, body: [agent('work')] }
  const snapshot = builtinFlow({ id: 'mine', body: [{ kind: 'loop', id: 'repeat', max: 2, until: { all: [] }, body: [agent('list'), map] }] })
  const round = (index: number) => [{ node: 'repeat', index }]
  const at = (r: number, index: number) => [...round(r), { node: 'each', index }]
  const execs = [
    flowExec({ node: 'list', status: 'ok', at: round(1), outputs: { items: Array.from({ length: 5 }, () => ({ title: 'Old' })) } }),
    ...Array.from({ length: 5 }, (_, i) => flowExec({ seq: i + 2, node: 'work', at: at(1, i + 1), lane: i + 1, status: 'ok' })),
    flowExec({ seq: 7, node: 'each', at: at(1, 4), status: 'ok', merge: { index: 4, lane: 4, how: 'dropped' } }),
    flowExec({ seq: 8, node: 'each', at: at(1, 5), status: 'ok', merge: { index: 5, lane: 5, how: 'clean' } }),
    flowExec({ seq: 9, node: 'list', status: 'ok', at: round(2), outputs: { items: [{ title: 'New A' }, { title: 'New B' }] } }),
    flowExec({ seq: 10, node: 'work', lane: 6, at: at(2, 1), status: active ? 'running' : 'ok' }),
    ...(!active ? [flowExec({ seq: 11, node: 'work', lane: 7, at: at(2, 2), status: 'ok' })] : []),
  ]
  render(<RunOutline flow={snapshot} execs={execs} run={flowRun({ lanes: active ? [lane({ node: 'each', no: 6, index: 1, at: at(2, 1) })] : undefined })} nodeParam="n" />)
  const headings = screen.getAllByText(/^Item \d$/).filter(e => e.parentElement?.tagName === 'P')
  expect(headings.map(e => e.textContent)).toEqual(['Item 1', 'Item 2', 'Item 3', 'Item 4', 'Item 5'])
  const item = (n: number) => within(headings[n - 1]!.parentElement!.parentElement!)
  expect(headings[0]!.parentElement).toHaveTextContent(active ? 'Working' : 'Merged')
  expect(headings[1]!.parentElement).toHaveTextContent(active ? 'Waiting for a slot' : 'Merged')
  expect(headings[2]!.parentElement).toHaveTextContent('Merged')
  expect(headings[3]!.parentElement).toHaveTextContent('Dropped')
  expect(headings[4]!.parentElement).toHaveTextContent('Merged')
  expect(item(1).getByText('Round 1')).toBeVisible()
  expect(item(1).getByText('Round 2')).toBeVisible()
  for (const n of [3, 4, 5]) {
    expect(item(n).getAllByText('Round 1').length).toBeGreaterThan(0)
    expect(item(n).queryByText('Round 2')).toBeNull()
  }
})

it('places each merge under its own part and marks a running resolution session', () => {
  show(flowRun({ lanes: [lane({ status: 'merging' }), lane({ no: 2, index: 2 })] }), [
    flowExec({ node: 'p', session_id: 'sess_resolve', merge: { index: 1, lane: 1, conflicts: ['file'] } }),
    flowExec({ seq: 2, node: 'daemon', lane: 2 }),
  ])
  const ui = part().parentElement!
  const other = screen.getByText('Part 2').parentElement!.parentElement!
  const merge = within(ui).getByText('Merge').closest('li')!
  expect(merge).toHaveAttribute('aria-current', 'step')
  expect(merge).toHaveClass('aria-current:bg-accent-subtle')
  expect(within(other).queryByText('Merge')).toBeNull()
  expect(within(other).getByText('Running').closest('li')).toHaveAttribute('aria-current', 'step')
})

it.each(['done', 'cancelled'] as const)('marks untouched map items as not started after the run is %s', status => {
  const snapshot = builtinFlow({ id: 'mine', body: [{ kind: 'map', id: 'each', max: 2, parallel: 2, over: { step: 'list', field: 'items' }, body: [agent('work')] }] })
  render(<RunOutline flow={snapshot} run={flowRun({ status, lanes: status === 'cancelled' ? [lane({ node: 'each', at: [{ node: 'each', index: 1 }], hold: 'capacity' })] : undefined })} execs={[flowExec({ node: 'list', status: 'ok', outputs: { items: [{ title: 'A' }, { title: 'B' }] } })]} nodeParam="n" />)
  for (const n of [1, 2]) expect(screen.getByText('Item ' + n).parentElement).toHaveTextContent('Not started')
  expect(screen.queryByText('Waiting for a slot')).toBeNull()
})

it.each([2, 7])('keeps the last reached map round when a later choice skips it despite having a list of %s items', count => {
  const map: FlowNode = { kind: 'map', id: 'each', parallel: 2, max: 8, over: { step: 'list', field: 'items' }, body: [agent('work')] }
  const snapshot = builtinFlow({ id: 'mine', body: [{ kind: 'loop', id: 'repeat', max: 2, until: { all: [] }, body: [
    agent('list'), { kind: 'choice', id: 'route', branches: [
      { when: { all: [] }, body: [map] }, { when: { all: [] }, body: [agent('other')] },
    ] },
  ] }] })
  const at = (round: number) => [{ node: 'repeat', index: round }]
  const execs = [
    flowExec({ node: 'list', status: 'ok', at: at(1), outputs: { items: Array.from({ length: 5 }, () => ({ title: 'Old' })) } }),
    flowExec({ seq: 2, node: 'route', at: at(1), status: 'ok', branch: 1 }),
    ...Array.from({ length: 5 }, (_, i) => flowExec({ seq: i + 3, node: 'each', at: [...at(1), { node: 'each', index: i + 1 }], status: 'ok', merge: { index: i + 1, lane: i + 1, how: 'clean' } })),
    flowExec({ seq: 8, node: 'list', at: at(2), status: 'ok', outputs: { items: Array.from({ length: count }, () => ({ title: 'Skipped' })) } }),
    flowExec({ seq: 9, node: 'route', at: at(2), status: 'ok', branch: 2 }),
    flowExec({ seq: 10, node: 'other', at: at(2), status: 'ok' }),
  ]
  render(<RunOutline flow={snapshot} run={flowRun({ status: 'done' })} execs={execs} nodeParam="n" />)
  const headings = screen.getAllByText(/^Item \d$/).filter(e => e.parentElement?.tagName === 'P')
  expect(headings.map(e => e.textContent)).toEqual(['Item 1', 'Item 2', 'Item 3', 'Item 4', 'Item 5'])
  for (const heading of headings) {
    expect(heading.parentElement).toHaveTextContent('Merged')
    const item = within(heading.parentElement!.parentElement!)
    expect(item.getByText('Round 1')).toBeVisible()
    expect(item.queryByText('Round 2')).toBeNull()
  }
})
