import { describe, expect, it } from 'vitest'
import { summary } from '@/test/factories'
import type { SessionItem } from '@/stores/sessions'
import { displayStatus, groupNodeSessions, groupSessions, isWorking } from './group'

const item = (o: Partial<SessionItem>): SessionItem => ({ ...summary(), node_id: 'n', cached_seq: 0, ...o })

describe('groupSessions', () => {
  it('groups by project, most recent activity first, scratch separate', () => {
    const g = groupSessions(
      [item({ id: '1', project: 'a', updated_at_ms: 10 }), item({ id: '2', project: 'b', updated_at_ms: 30 }), item({ id: '3', updated_at_ms: 20 }), item({ id: '4', project: 'a', updated_at_ms: 40 })],
      [],
    )
    expect(g.projects.map((p) => p.name)).toEqual(['a', 'b'])
    expect(g.projects[0]!.sessions.map((s) => s.id)).toEqual(['4', '1'])
    expect(g.scratch.map((s) => s.id)).toEqual(['3'])
  })
  it('hides archived sessions unless asked and keeps empty projects', () => {
    const projects = [{ name: 'empty', path: '/x', modified_at_ms: 5, active_sessions: 0 }]
    const g = groupSessions([item({ id: '1', project: 'a', archived: true })], projects)
    expect(g.projects.map((p) => p.name)).toEqual(['empty'])
    expect(groupSessions([item({ id: '1', project: 'a', archived: true })], projects, { includeArchived: true }).projects.map((p) => p.name)).toContain('a')
  })
  it('sums pending permissions per project', () => {
    const g = groupSessions([item({ id: '1', project: 'a', pending_permissions: 2 }), item({ id: '2', project: 'a', pending_permissions: 1 })], [])
    expect(g.projects[0]!.pending).toBe(3)
  })
})

describe('groupNodeSessions', () => {
  const proj = (name: string, modified_at_ms = 0) => ({ name, path: `/${name}`, modified_at_ms, active_sessions: 0 })

  it('merges the projects of every given node, same-named projects stay separate groups', () => {
    const g = groupNodeSessions(
      [
        { id: 'a', projects: [proj('app'), proj('only-a')] },
        { id: 'b', projects: [proj('app')] },
      ],
      [item({ id: '1', node_id: 'a', project: 'app', updated_at_ms: 10 }), item({ id: '2', node_id: 'b', project: 'app', updated_at_ms: 30 })],
    )
    expect(g.projects.map((p) => [p.nodeId, p.name, p.sessions.map((s) => s.id)])).toEqual([
      ['b', 'app', ['2']],
      ['a', 'app', ['1']],
      ['a', 'only-a', []],
    ])
  })

  it('once the node has listed its projects, a project it no longer has (trashed, unlinked, deleted by hand) is not a group', () => {
    const sessions = [item({ id: '1', node_id: 'a', project: 'gone', updated_at_ms: 30 }), item({ id: '2', node_id: 'a', project: 'app', updated_at_ms: 10 })]
    expect(groupNodeSessions([{ id: 'a', projects: [proj('app')], projectsLoaded: true }], sessions).projects.map((p) => p.name)).toEqual(['app'])
    // 没拉到过项目列表（离线、没有缓存）：不知道哪些还在，照旧按会话里的名字分组
    expect(groupNodeSessions([{ id: 'a', projects: [], projectsLoaded: false }], sessions).projects.map((p) => p.name)).toEqual(['gone', 'app'])
  })

  it('leaves out sessions of nodes that are not given, scratch merged newest first', () => {
    const g = groupNodeSessions(
      [
        { id: 'a', projects: [] },
        { id: 'b', projects: [] },
      ],
      [item({ id: '1', node_id: 'a', updated_at_ms: 10 }), item({ id: '2', node_id: 'b', updated_at_ms: 20 }), item({ id: '3', node_id: 'c', updated_at_ms: 30 }), item({ id: '4', node_id: 'c', project: 'x' })],
    )
    expect(g.scratch.map((s) => s.id)).toEqual(['2', '1'])
    expect(g.projects).toEqual([])
  })
})

describe('isWorking / displayStatus', () => {
  it('a session whose main turn is over but still has background tasks is working, shown as running in background', () => {
    expect(isWorking({ status: 'idle', background_tasks: 1 })).toBe(true)
    expect(displayStatus({ status: 'idle', background_tasks: 1 })).toBe('background')
    // 回合数 / 预算用完的 ended 进程也可能还挂着后台任务（docs/spec/daemon.md § 7.3）
    expect(displayStatus({ status: 'ended', background_tasks: 2 })).toBe('background')
  })
  it('an idle session without background tasks is not working; a running turn keeps its own status', () => {
    expect(isWorking({ status: 'idle', background_tasks: 0 })).toBe(false)
    expect(isWorking({ status: 'idle' })).toBe(false)
    expect(displayStatus({ status: 'idle' })).toBe('idle')
    expect(isWorking({ status: 'running' })).toBe(true)
    expect(displayStatus({ status: 'running', background_tasks: 3 })).toBe('running')
    expect(displayStatus({ status: 'waiting_permission', background_tasks: 3 })).toBe('waiting_permission')
  })
})
