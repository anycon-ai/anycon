import { useTranslation } from 'react-i18next'
import type { WorkspaceBranchesResult } from '@/protocol'
import { SelectGroup, SelectOption } from '@/ui/Select'
import type { BranchesState } from './useBranches'

/** base 下拉的项：默认基准（不在两组里时单独列出）、本地分支、远端分支；分支列表没取到时只有一项值为 `""` 的占位。 */
export function BaseOptions({ branches }: { branches: BranchesState }) {
  const { t } = useTranslation()
  if (branches.state !== 'ready') return <SelectOption value="">{branches.state === 'loading' ? t('workspace.baseLoading') : t('workspace.baseDefault')}</SelectOption>
  const b: WorkspaceBranchesResult = branches.branches
  const listed = new Set([...b.local, ...b.remote])
  return (
    <>
      {listed.has(b.default_base) ? null : <SelectOption value={b.default_base}>{b.default_base}</SelectOption>}
      {b.local.length > 0 ? (
        <SelectGroup label={t('workspace.localBranches')}>
          {b.local.map((name) => (
            <SelectOption key={`l:${name}`} value={name}>
              {name}
            </SelectOption>
          ))}
        </SelectGroup>
      ) : null}
      {b.remote.length > 0 ? (
        <SelectGroup label={t('workspace.remoteBranches')}>
          {b.remote.map((name) => (
            <SelectOption key={`r:${name}`} value={name}>
              {name}
            </SelectOption>
          ))}
        </SelectGroup>
      ) : null}
    </>
  )
}
