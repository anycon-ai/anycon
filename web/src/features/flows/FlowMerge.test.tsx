import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import { builtinFlow, flowExec, flowRun, worktree } from '@/test/factories'
import { copyText } from '@/lib/clipboard'
import { MergePauseDetail } from './FlowMerge'

vi.mock('@/lib/clipboard', () => ({ copyText: vi.fn().mockResolvedValue(undefined) }))
const flow = builtinFlow({ id: 'mine', body: [{ kind: 'parallel', id: 'p', title: 'Together', branches: [{ body: [] }, { body: [] }] }] })
const exec = flowExec({ seq: 3, node: 'p', status: 'failed', merge: { index: 2, lane: 2, conflicts: ['<script>file</script>'] } })

it('describes the conflict, shows untrusted files and copies the root worktree path', async () => {
  const run = flowRun({ status: 'paused', pause: { reason: 'merge_conflict', node: 'p', seq: 3, detail: 'unresolved' }, worktree: worktree({ path: '/tmp/root' }) })
  const { container } = render(<MergePauseDetail run={run} detail={{ flow, execs: [exec] }} />)
  expect(screen.getByText('Conflicts merging part 2 of Together')).toBeVisible()
  expect(screen.getByText('The agent could not resolve these conflicts.')).toBeVisible()
  fireEvent.click(screen.getByText('Files with conflicts'))
  expect(screen.getByText('<script>file</script>')).toBeVisible()
  expect(container.querySelector('script')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Copy worktree path' }))
  await waitFor(() => expect(copyText).toHaveBeenCalledWith('/tmp/root'))
})

it('uses the parent worktree when the merging construct is nested in another part', () => {
  const run = flowRun({ pause: { reason: 'merge_conflict', node: 'p', seq: 3 }, worktree: worktree({ path: '/tmp/root' }), lanes: [
    { no: 1, node: 'outer', index: 1, at: [], fork_sha: 'a', status: 'running', worktree: worktree({ path: '/tmp/parent' }) },
    { no: 2, node: 'p', index: 2, parent: 1, at: [], fork_sha: 'b', status: 'conflict', worktree: worktree({ path: '/tmp/child' }) },
  ] })
  render(<MergePauseDetail run={run} detail={{ flow, execs: [{ ...exec, lane: 1 }] }} />)
  expect(screen.getByText('/tmp/parent')).toBeVisible()
  expect(screen.queryByText('/tmp/root')).toBeNull()
  expect(screen.queryByText('/tmp/child')).toBeNull()
  expect(screen.queryByText('The agent could not resolve these conflicts.')).toBeNull()
})

it('names map conflicts as items', () => {
  const map = builtinFlow({ body: [{ kind: 'map', id: 'p', title: 'Tasks', max: 3, parallel: 2, over: { step: 'list', field: 'items' }, body: [] }] })
  render(<MergePauseDetail run={flowRun({ pause: { reason: 'merge_conflict', node: 'p', seq: 3 } })} detail={{ flow: map, execs: [exec] }} />)
  expect(screen.getByText('Conflicts merging item 2 of Tasks')).toBeVisible()
})
