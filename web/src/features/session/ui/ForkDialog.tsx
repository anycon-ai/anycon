// 选择分叉的工作位置，按需发送第一条消息。
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, ClearableSetting, SessionSettings, SessionSummary, SessionWorkspace, SessionWorkspaceMode } from '@/protocol'
import { WorkspacePicker } from '@/components/WorkspacePicker'
import { branchNameProblem } from '@/features/worktree/branch'
import { useBranches } from '@/features/worktree/useBranches'
import { describeError } from '@/lib/errors'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Select, Textarea } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { forkSession } from '../actions'

const clearableSettings = ['env', 'mode', 'model', 'thinking', 'system_prompt_append', 'max_turns', 'max_budget_usd'] as const satisfies readonly ClearableSetting[]

export function ForkDialog({ nodeId, source, agentModes, worktreeReady, branchPrefix, uncommitted, disabledReason, onClose, onCreated }: {
  nodeId: string
  source: SessionSummary
  agentModes?: AgentInfo['modes']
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
  const [clear, setClear] = useState<ClearableSetting[]>([])
  const [settings, setSettings] = useState<SessionSettings>({})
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
        ...(base ? { base } : {}),
        branch: branch.trim() || undefined,
      }
    }
    setSaving(true)
    setError(null)
    try {
      onCreated(await forkSession(nodeId, {
        session_id: source.id,
        prompt: prompt.trim() || undefined,
        workspace,
        ...(clear.length ? { clear } : {}),
        ...(Object.keys(settings).length ? { settings } : {}),
      }))
    } catch (e) {
      setError(e)
    } finally {
      setSaving(false)
    }
  }
  const rpcError = error instanceof RpcCallError ? error : undefined
  const reason = rpcError?.reason
  const field = rpcError?.field
  const forbiddenMode = rpcError?.code === 'forbidden' && field === 'mode'
  const rejectedSetting = rpcError?.code === 'invalid_settings' || forbiddenMode ? field : undefined
  const key = rejectedSetting?.startsWith('env.') ? 'env' : rejectedSetting
  const clearable = clearableSettings.find((name) => name === key && !clear.includes(name))
  const option = key?.startsWith('options.') ? key.slice('options.'.length) : undefined
  const canDropOption = option && settings.options?.[option] !== null
  const chooseMode = forbiddenMode && (clear.includes('mode') || settings.mode !== undefined)
  const allowedModes = agentModes?.filter((item) => item.risk !== 'dangerous') ?? []
  const errorLabel = reason === 'busy' ? t('fork.retryBusy')
    : reason === 'no_agent_session' ? t('fork.noConversation')
    : reason === 'source_branch_missing' ? t('fork.branchMissing')
    : reason === 'scratch_copy_failed' ? t('fork.scratchError')
    : forbiddenMode ? t('fork.dangerousMode')
    : rejectedSetting && reason ? t('fork.settingRejected', { setting: rejectedSetting, reason })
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
            inheritedBaseLabel={source.worktree ? t('fork.base', { base: source.worktree.base }) : undefined}
          />
        ) : <p className="text-sm text-fg-muted">{t('fork.scratch')}</p>}
        {sourceBranch && uncommitted > 0 ? <p className="text-sm text-fg-muted" role="status">{t('fork.uncommitted')}</p> : null}
        <label className="block space-y-1 text-sm">
          <span>{t('fork.prompt')}</span>
          <Textarea className="w-full" value={prompt} rows={3} onChange={(e) => setPrompt(e.target.value)} />
        </label>
        {errorLabel ? <p className="text-sm text-danger" role="alert">{errorLabel}</p> : null}
        {clearable && !chooseMode ? (
          <Button type="button" variant="outline" onClick={() => { setClear([...clear, clearable]); setError(null) }}>
            {t('fork.omitSetting', { setting: clearable })}
          </Button>
        ) : null}
        {canDropOption ? (
          <Button type="button" variant="outline" onClick={() => {
            setSettings({ ...settings, options: { ...settings.options, [option]: null } })
            setError(null)
          }}>
            {t('fork.omitSetting', { setting: option })}
          </Button>
        ) : null}
        {chooseMode && allowedModes.length > 0 ? (
          <label className="block space-y-1 text-sm">
            <span>{t('fork.chooseMode')}</span>
            <Select value={settings.mode ?? ''} onChange={(e) => {
              setSettings({ ...settings, mode: e.target.value || undefined })
              setClear(clear.filter((field) => field !== 'mode'))
            }}>
              <option value="" disabled>{t('fork.chooseMode')}</option>
              {allowedModes.map((item) => <option key={item.id} value={item.id}>{item.label}</option>)}
            </Select>
          </label>
        ) : null}
        {clear.length ? <p className="text-sm text-fg-muted" role="status">{t('fork.omittedSettings', { settings: clear.join(', ') })}</p> : null}
        {disabledReason ? <p className="text-sm text-fg-muted" role="status">{disabledReason}</p> : null}
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" disabled={saving} onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" loading={saving} disabled={!!disabledReason || !!branchProblem}>{t('fork.action')}</Button>
        </div>
      </form>
    </Dialog>
  )
}
