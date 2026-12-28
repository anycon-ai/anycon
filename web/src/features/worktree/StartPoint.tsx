import { useTranslation } from 'react-i18next'
import { Select, SelectOption } from '@/ui/Select'
import { cleanOneLine } from '@/features/todos/validate'
import { BaseOptions } from './BaseOptions'
import type { BranchesState } from './useBranches'

/** 起点下面那句话的种类和要填的名字；`null` = 没有可以肯定的话可说。 */
function startNote(branches: BranchesState, base: string | null): { key: 'remote' | 'remoteOnly' | 'local' | 'detached' | 'other' | 'loading' | 'failed'; ref?: string; current?: string } | null {
  if (branches.state !== 'ready') {
    // 选过的起点会照样发出去，列表在不在都一样
    if (base !== null) return { key: 'other', ref: base }
    return branches.state === 'loading' ? { key: 'loading' } : branches.state === 'error' ? { key: 'failed' } : null
  }
  const { current, default_base, local, remote } = branches.branches
  const ref = base ?? default_base
  // 这句话说的是分支。有同名标签时节点解析起点提交时标签优先（记下的引用名仍是分支，daemon.md § 10.1 的已知限制），
  // `workspace.branches` 不带标签，这里看不出来。本地和远端跟踪分支同名时按本地分支。当前分支可能不在列表里（anycon 自己的分支、列表被截断）
  if (local.includes(ref) || ref === current) return { key: 'local', ref }
  if (remote.includes(ref)) return current ? { key: 'remote', ref, current } : { key: 'remoteOnly', ref }
  // detached 时默认基准是 HEAD 的完整提交号
  if (!current && ref === default_base && /^[0-9a-f]{40,64}$/.test(ref)) return { key: 'detached', ref: ref.slice(0, 12) }
  return { key: 'other', ref }
}

/**
 * 派发和开始流程时的「起点」（web.md § 4.12、§ 17.1）：新 worktree 从哪里建，下面写明带上了什么、没带什么。
 * `base = null` 是节点的默认基准，请求里不带 `base`。
 */
export function StartPoint({ branches, base, onChange, dirty, disabled }: {
  branches: BranchesState
  base: string | null
  onChange: (base: string | null) => void
  dirty: boolean
  disabled: boolean
}) {
  const { t } = useTranslation()
  const ready = branches.state === 'ready' ? branches.branches : undefined
  const listed = ready ? [ready.default_base, ...ready.local, ...ready.remote] : []
  const note = startNote(branches, base)
  return (
    <div className="space-y-1">
      <label className="block space-y-1 font-medium">
        {t('dispatch.start.label')}
        <Select
          aria-label={t('dispatch.start.label')}
          data-testid="dispatch-base"
          value={base ?? ready?.default_base ?? ''}
          disabled={disabled || (!ready && base === null)}
          onValueChange={(next) => onChange(next === '' || next === ready?.default_base ? null : next)}
        >
          <BaseOptions branches={branches} />
          {/* 选过的起点不在现在的列表里（没读到列表、分支删了）：照样列出，看得见发的是什么 */}
          {base !== null && !listed.includes(base) ? <SelectOption value={base}>{base}</SelectOption> : null}
        </Select>
      </label>
      {note ? (
        <p className="text-xs text-fg-muted [overflow-wrap:anywhere]" data-testid="dispatch-base-note" data-kind={note.key}>
          {t(`dispatch.start.${note.key}`, { ref: cleanOneLine(note.ref ?? ''), current: cleanOneLine(note.current ?? '') })}
        </p>
      ) : null}
      {dirty ? (
        <p className="text-xs text-fg-muted" data-testid="dispatch-base-dirty">
          {t('dispatch.start.dirty')}
        </p>
      ) : null}
    </div>
  )
}
