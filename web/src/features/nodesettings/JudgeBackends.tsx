import { useState } from 'react'
import { Pencil, Plus, Sparkles, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, ConfigChange, JudgeBackendInfo, JudgeInfo, NodeConfigResult, NodeDeleteJudgeBackendParams, NodeSetConfigParams, NodeSetJudgeBackendParams } from '@/protocol'
import { refreshNodeInfo } from '@/features/spaces/manage'
import { describeError } from '@/lib/errors'
import { warnOnError } from '@/lib/log'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Card, Chip } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { JudgeBackendForm } from './JudgeBackendForm'
import { backendNameFor, canManageJudge, isRemoteEditable, readyOneshotAgents, slotsUsing } from './judgeBackends'

/** 把 `node.set_judge_backend` / `delete_judge_backend` 回的摘要写进节点的 store（daemon 不会为这个推新的 `node.info`）。 */
export function applyJudgeSummary(nodeId: string, judge: JudgeInfo): void {
  const info = useNodes.getState().byId[nodeId]?.info
  if (info) useNodes.getState().setInfo(nodeId, { ...info, judge })
}

/**
 * 节点设置 →「Twin」里的判断后端管理（docs/spec/web.md § 4.8）：列出后端、新建 / 编辑 / 删除。
 * 只在节点有 `capabilities.judge_backends` 时渲染；旧 daemon 的后端只能写在节点的配置文件里，调用方显示老的说明。
 * 没有任何后端、节点上又有已安装并登录的、支持单次调用的 agent 时，给一个一键入口：建一个 agent 后端并选作分流后端。
 */
export function JudgeBackends({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const [form, setForm] = useState<{ mode: 'create' } | { mode: 'edit'; backend: JudgeBackendInfo } | null>(null)
  const [deleting, setDeleting] = useState<JudgeBackendInfo | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  // 一键设置建好了后端、但没能选作分流后端：留着这个名字，给一个明确的「用它做分流」入口
  const [unselected, setUnselected] = useState<{ name: string; agent: string } | null>(null)
  if (!entry || !canManageJudge(entry.info)) return null
  const judge = entry.info?.judge
  const backends = judge?.backends ?? []
  const offline = entry.conn !== 'ready'
  const quick = backends.length === 0 ? readyOneshotAgents(entry.agents) : []
  // 选上了、或者后端已经不在了（删掉了）：不用再提示
  const pendingSelection = unselected && judge?.triage !== unselected.name && backends.some((b) => b.name === unselected.name) ? unselected : null

  /** 把后端选作分流后端，并让 store 里的 `node.info` 跟上（后端列表和 `judge.triage` 一起变，表单只重读一次）。 */
  const selectForTriage = async (name: string, summary: JudgeInfo | null): Promise<void> => {
    const changes: ConfigChange[] = [{ key: 'judge.triage', value: name }]
    const set: NodeSetConfigParams = { changes }
    await rpc().request<NodeConfigResult>(nodeId, 'node.set_config', set)
    await refreshNodeInfo(nodeId).catch((e: unknown) => {
      warnOnError('refresh node.info after choosing the triage backend')(e)
      if (summary) applyJudgeSummary(nodeId, summary)
    })
  }

  // 一键设置分两步：建后端、再选作分流后端。第二步失败（比如 `judge.triage` 被环境变量接管）时不去删刚建的后端：
  // 删除本身也可能失败，那样会留下一个用户没要求过的、说不清的状态；选择这一步是幂等的，留着重试按钮没有副作用。
  // 建好的后端的摘要先不写进 store：后端列表一变，设置表单就会重读，要等 `judge.triage` 也写好之后。
  const startWithAgent = async (agent: AgentInfo): Promise<void> => {
    setBusy(`agent:${agent.id}`)
    const name = backendNameFor(agent.id, backends.map((b) => b.name))
    let summary: JudgeInfo | null = null
    try {
      const params: NodeSetJudgeBackendParams = { name, kind: 'agent', agent: agent.id }
      summary = await rpc().request<JudgeInfo>(nodeId, 'node.set_judge_backend', params)
      await selectForTriage(name, summary)
      toast.success(t('judgeBackends.quickDone', { agent: agent.label }))
    } catch (e) {
      if (summary) {
        // 后端已经建好、只是没选上：让它出现在列表里，说清楚，并留一个入口
        applyJudgeSummary(nodeId, summary)
        setUnselected({ name, agent: agent.label })
        toast.error(t('judgeBackends.quickNotSelected', { name, error: describeError(e, t) }))
      } else toast.error(describeError(e, t))
    } finally {
      setBusy(null)
    }
  }

  const finishSelection = async (): Promise<void> => {
    if (!unselected) return
    setBusy(`finish:${unselected.name}`)
    try {
      await selectForTriage(unselected.name, null)
      toast.success(t('judgeBackends.quickDone', { agent: unselected.agent }))
      setUnselected(null)
    } catch (e) {
      toast.error(describeError(e, t))
    } finally {
      setBusy(null)
    }
  }

  const remove = async (): Promise<void> => {
    if (!deleting) return
    setBusy(`delete:${deleting.name}`)
    try {
      const params: NodeDeleteJudgeBackendParams = { name: deleting.name }
      applyJudgeSummary(nodeId, await rpc().request<JudgeInfo>(nodeId, 'node.delete_judge_backend', params))
      toast.success(t('judgeBackends.deleted', { name: deleting.name }))
      setDeleting(null)
    } catch (e) {
      toast.error(e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'forbidden' && e.reason === 'local_backend' ? t('judgeBackends.errors.localBackend') : describeError(e, t))
    } finally {
      setBusy(null)
    }
  }

  const using = deleting ? slotsUsing(judge, deleting.name) : []
  return (
    <section className="space-y-3" data-testid="judge-backends">
      <div className="flex items-center justify-between gap-3">
        <div>
          <h3 className="text-sm font-medium">{t('judgeBackends.title')}</h3>
          <p className="text-xs text-fg-subtle">{t('judgeBackends.hint')}</p>
        </div>
        <Button size="sm" variant="outline" icon={<Plus className="size-4" />} disabled={offline} onClick={() => setForm({ mode: 'create' })} data-testid="judge-add">
          {t('judgeBackends.add')}
        </Button>
      </div>

      {quick.length > 0 ? (
        <Card tone="accent" className="space-y-2 p-3" testId="judge-quick">
          <p className="text-sm">{t('judgeBackends.quickHint')}</p>
          <div className="flex flex-wrap gap-2">
            {quick.map((a) => (
              <Button key={a.id} size="sm" variant="primary" icon={<Sparkles className="size-4" />} loading={busy === `agent:${a.id}`} disabled={offline || busy !== null} onClick={() => void startWithAgent(a)} data-testid={`judge-quick-${a.id}`}>
                {t('judgeBackends.quickUse', { agent: a.label })}
              </Button>
            ))}
          </div>
        </Card>
      ) : null}

      {pendingSelection ? (
        <Card tone="warning" className="space-y-2 p-3" testId="judge-finish">
          <p className="text-sm">{t('judgeBackends.finishHint', { name: pendingSelection.name })}</p>
          <Button size="sm" variant="primary" loading={busy === `finish:${pendingSelection.name}`} disabled={offline || busy !== null} onClick={() => void finishSelection()} data-testid="judge-finish-use">
            {t('judgeBackends.finishUse')}
          </Button>
        </Card>
      ) : null}

      {backends.length === 0 ? (
        <p className="text-sm text-fg-subtle" data-testid="judge-empty">
          {quick.length > 0 ? t('judgeBackends.emptyWithAgents') : t('judgeBackends.empty')}
        </p>
      ) : (
        <ul className="space-y-2">
          {backends.map((b) => {
            const editable = isRemoteEditable(b)
            const slots = slotsUsing(judge, b.name)
            return (
              <li key={b.name} data-testid="judge-backend" data-name={b.name}>
                <Card className="space-y-1.5 p-3">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span className="font-medium" data-testid="judge-backend-name">
                      {b.name}
                    </span>
                    <Chip>{b.kind === 'agent' ? t('judgeBackends.kindAgent') : b.kind === 'api' ? t('judgeBackends.kindApi') : t('judgeBackends.kindUnknown')}</Chip>
                    {slots.map((s) => (
                      <Chip key={s} tone="accent" testId="judge-backend-slot">
                        {t(`judgeBackends.slot.${s}`)}
                      </Chip>
                    ))}
                    {b.problem ? (
                      <Chip tone="warning" testId="judge-backend-problem">
                        {t(`judgeBackends.problem.${b.problem}`, { defaultValue: t('judgeBackends.problem.unknown') })}
                      </Chip>
                    ) : null}
                  </div>
                  <p className="text-xs text-fg-subtle" data-testid="judge-backend-detail">
                    {[b.kind === 'agent' && b.agent ? t('judgeBackends.viaAgent', { agent: b.agent }) : null, b.kind === 'api' && b.format ? t('judgeBackends.viaFormat', { format: b.format }) : null, b.model || null].filter(Boolean).join(' · ')}
                  </p>
                  {editable ? (
                    <div className="flex gap-2 pt-1">
                      <Button size="sm" variant="outline" icon={<Pencil className="size-4" />} disabled={offline || busy !== null} onClick={() => setForm({ mode: 'edit', backend: b })} data-testid="judge-edit">
                        {t('judgeBackends.edit')}
                      </Button>
                      <Button size="sm" variant="outline-danger" icon={<Trash2 className="size-4" />} disabled={offline || busy !== null} onClick={() => setDeleting(b)} data-testid="judge-delete">
                        {t('judgeBackends.delete')}
                      </Button>
                    </div>
                  ) : (
                    <p className="text-xs text-fg-muted" data-testid="judge-local">
                      {t('judgeBackends.local')}
                    </p>
                  )}
                </Card>
              </li>
            )
          })}
        </ul>
      )}

      {form ? <JudgeBackendForm key={form.mode === 'edit' ? form.backend.name : 'new'} nodeId={nodeId} backend={form.mode === 'edit' ? form.backend : null} onClose={() => setForm(null)} /> : null}

      <Dialog open={deleting !== null} onOpenChange={(o) => !o && busy === null && setDeleting(null)} title={t('judgeBackends.deleteTitle', { name: deleting?.name ?? '' })} description={using.length > 0 ? t('judgeBackends.deleteUsed', { slots: using.map((s) => t(`judgeBackends.slot.${s}`)).join(', ') }) : t('judgeBackends.deleteBody')} closeLabel={t('common.close')} testId="judge-delete-dialog">
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setDeleting(null)} disabled={busy !== null}>
            {t('common.cancel')}
          </Button>
          <Button variant="danger" loading={busy?.startsWith('delete:')} onClick={() => void remove()} data-testid="judge-delete-confirm">
            {t('judgeBackends.delete')}
          </Button>
        </div>
      </Dialog>
    </section>
  )
}
