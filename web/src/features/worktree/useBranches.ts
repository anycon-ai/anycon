import { useEffect, useState } from 'react'
import type { WorkspaceBranchesResult } from '@/protocol'
import { rpc } from '@/transport/instance'

export type BranchesState = { state: 'idle' } | { state: 'loading' } | { state: 'ready'; branches: WorkspaceBranchesResult } | { state: 'error'; error: unknown }

/**
 * 新建会话选 base 用的分支列表（`workspace.branches`）。`enabled` 变成 true 时拉一次（选了「新 worktree」才需要），
 * 项目换了重新拉；失败不挡新建——base 下拉退回「默认」，由 daemon 决定。
 * `revision` 变了（派发对话框用它带上项目数据里的当前分支）也重新拉，这期间不沿用旧的列表。这里不监视仓库：
 * 在节点上 `git switch`，要等项目数据刷新、报告了另一个分支才看得到。
 * `discardWhenDisabled`：`enabled` 变回 false 时丢掉列表，下次启用先是 `loading`，不把旧列表当现状。缺省保留旧列表：
 * 新建会话和分叉在分支列表不是 `ready` 时发送不带 `base`（`effectiveBase`），丢掉会让重读期间的发送丢掉已经选的 base。
 */
export function useBranches(nodeId: string, project: string | null | undefined, enabled: boolean, revision = '', discardWhenDisabled = false): BranchesState {
  const [state, setState] = useState<{ key: string; value: BranchesState } | null>(null)
  const key = `${nodeId}\u0000${project ?? ''}\u0000${revision}`

  useEffect(() => {
    if (!enabled || !project) return
    let alive = true
    rpc()
      .request<WorkspaceBranchesResult>(nodeId, 'workspace.branches', { project })
      .then((branches) => alive && setState({ key, value: { state: 'ready', branches } }))
      .catch((error: unknown) => {
        console.warn('anycon: could not list the project’s branches; the daemon will pick the base', error)
        if (alive) setState({ key, value: { state: 'error', error } })
      })
    return () => {
      alive = false
      if (discardWhenDisabled) setState(null)
    }
  }, [enabled, nodeId, project, key, discardWhenDisabled])

  if (!enabled || !project) return { state: 'idle' }
  return state && state.key === key ? state.value : { state: 'loading' }
}
