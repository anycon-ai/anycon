// 选择分叉的工作位置，按需发送第一条消息。
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { SessionSummary, SessionWorkspace, SessionWorkspaceMode } from '@/protocol'
import { WorkspacePicker } from '@/components/WorkspacePicker'
import { branchNameProblem } from '@/features/worktree/branch'
import { useBranches } from '@/features/worktree/useBranches'
import { describeError } from '@/lib/errors'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { forkSession } from '../actions'

export function ForkDialog({ nodeId, source, worktreeReady, branchPrefix, uncommitted, disabledReason, onClose, onCreated }: {
  nodeId: string
  source: SessionSummary
  worktreeReady: boolean
  branchPrefix?: string
  uncommitted: number
  disabledReason?: string
  onClose: () => void
  onCreated: (id: string) => void
}) {
  const { t } = useTranslation()
  const sourceBranch = source.worktree?.branch
  const initialMode = sourceBranch ? 'worktree' : 'local'
  const [mode, setMode] = useState<SessionWorkspaceMode>(initialMode)
  const [base, setBase] = useState<string | null>(null)
  const [branch, setBranch] = useState('')
  const [prompt, setPrompt] = useState('')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<unknown>(null)
  const branches = useBranches(nodeId, source.project, worktreeReady && mode === 'worktree')
  const branchProblem = mode === 'worktree' && branchNameProblem(branch)
  const submit = async (): Promise<void> => {
    let workspace: SessionWorkspace | undefined
    if (mode === 'local' && initialMode !== 'local') workspace = { mode }
    if (mode === 'worktree' && (initialMode !== 'worktree' || base || branch.trim())) {
      workspace = {
        mode,
        base: base || (sourceBranch ? `refs/heads/${sourceBranch}` : undefined),
        branch: branch.trim() || undefined,
      }
    }
    setSaving(true)
    setError(null)
    try {
      onCreated(await forkSession(nodeId, { session_id: source.id, prompt: prompt.trim() || undefined, workspace }))
    } catch (e) {
      setError(e)
    } finally {
      setSaving(false)
    }
  }
  const reason = error instanceof RpcCallError ? error.reason : undefined
  const errorLabel = reason === 'busy' ? t('fork.busy')
    : reason === 'no_agent_session' ? t('fork.noConversation')
    : reason === 'source_branch_missing' ? t('fork.branchMissing')
    : reason === 'scratch_copy_failed' ? t('fork.scratchError')
    : error ? describeError(error, t) : undefined

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !saving) onClose() }} title={t('fork.action')} closeLabel={t('common.close')}>
      <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); if (!saving && !disabledReason && !branchProblem) void submit() }}>
        {source.project ? (
          <WorkspacePicker
            mode={mode}
            onModeChange={setMode}
            disabled={!worktreeReady}
            branches={branches}
            base={base}
            onBaseChange={(value) => setBase(value || null)}
            branch={branch}
            onBranchChange={setBranch}
            branchPrefix={branchPrefix}
            inheritedBaseLabel={sourceBranch ? t('fork.base', { branch: sourceBranch }) : undefined}
          />
        ) : <p className="text-sm text-fg-muted">{t('fork.scratch')}</p>}
        {sourceBranch && uncommitted > 0 ? <p className="text-sm text-fg-muted" role="status">{t('fork.uncommitted')}</p> : null}
        <label className="block space-y-1 text-sm">
          <span>{t('fork.prompt')}</span>
          <Textarea className="w-full" value={prompt} rows={3} onChange={(e) => setPrompt(e.target.value)} />
        </label>
        {errorLabel ? <p className="text-sm text-danger" role="alert">{errorLabel}</p> : null}
        {disabledReason ? <p className="text-sm text-fg-muted" role="status">{disabledReason}</p> : null}
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" disabled={saving} onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" loading={saving} disabled={!!disabledReason || !!branchProblem}>{t('fork.action')}</Button>
        </div>
      </form>
    </Dialog>
  )
}
