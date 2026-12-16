import { useState, type FormEvent } from 'react'
import { useTranslation } from 'react-i18next'
import type { JudgeBackendInfo, JudgeEffort, JudgeInfo, NodeSetJudgeBackendParams } from '@/protocol'
import { describeError } from '@/lib/errors'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Segmented } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { applyJudgeSummary } from './JudgeBackends'
import { nodePasswordInputProps } from './nodePassword'
import { OwnerPasswordDialog } from './OwnerPasswordDialog'
import { formatLimitDuration } from './limits'
import { backendProblems, oneshotAgents, type BackendDraft } from './judgeBackends'
import { ownerFailure, type OwnerFailure, type OwnerOutcome } from './ownerConfirm'
import { Select, SelectOption } from '@/ui/Select'

const EFFORTS: JudgeEffort[] = ['low', 'medium', 'high', 'xhigh', 'max']
const CUSTOM_MODEL = '__custom'

/**
 * 新建 / 编辑一个判断后端。`backend = null` 是新建。
 * - agent 后端：用节点上已装好、登录好的 agent 做一次不带工具的单次调用，不要节点口令；
 * - api 后端：daemon 把分流 / 提炼的内容直接发给填的地址，要节点口令（提交被拒了才弹，见 `OwnerPasswordDialog`）。
 * daemon 从不回传密钥和地址，所以编辑 api 后端时这两项是空的：要重新填；密钥留空只在格式和地址都没变时沿用已存的那个。
 * 时限、思考深度、输出 token 上限、模型是摘要里给的（`timeout_ms` / `effort` / `max_output_tokens`），编辑时预填；
 * 旧 daemon 不给这几项，保存会把它们重置为默认值，表单里有一条说明。
 */
export function JudgeBackendForm({ nodeId, backend, onClose }: { nodeId: string; backend: JudgeBackendInfo | null; onClose: () => void }) {
  const { t } = useTranslation()
  const agents = useNodes((s) => s.byId[nodeId]?.agents) ?? []
  const creating = backend === null
  const candidates = oneshotAgents(agents)
  const firstReady = candidates.find((a) => a.status === 'ready') ?? candidates[0]
  const [d, setD] = useState<BackendDraft>({
    name: '',
    kind: backend?.kind === 'api' ? 'api' : 'agent',
    agent: backend?.agent ?? firstReady?.id ?? '',
    model: backend?.model ?? '',
    timeout: backend?.timeout_ms != null ? formatLimitDuration(backend.timeout_ms) : '',
    format: backend?.format === 'openai' ? 'openai' : 'anthropic',
    baseUrl: '',
    apiKey: '',
    maxOutputTokens: backend?.max_output_tokens != null ? String(backend.max_output_tokens) : '',
    effort: backend?.effort ?? '',
  })
  const [custom, setCustom] = useState(() => !!backend?.model && !(agents.find((a) => a.id === backend.agent)?.models ?? []).some((m) => m.id === backend.model))
  const [touched, setTouched] = useState(false)
  const [serverErrors, setServerErrors] = useState<Record<string, string>>({})
  const [formError, setFormError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [ownerPrompt, setOwnerPrompt] = useState<OwnerFailure | null>(null)

  const set = (patch: Partial<BackendDraft>): void => {
    setD((cur) => ({ ...cur, ...patch }))
    setServerErrors({})
    setFormError(null)
  }
  const name = backend?.name ?? d.name.trim()
  const problems = backendProblems({ ...d, name }, creating)
  const shown = (field: string): string | undefined => {
    const reason = serverErrors[field] ?? (touched ? problems[field] : undefined)
    return reason ? t(`judgeBackends.errors.${field}.${reason}`, { defaultValue: t('judgeBackends.errors.generic') }) : undefined
  }

  const agentInfo = agents.find((a) => a.id === d.agent)
  const models = agentInfo?.models ?? []

  const submit = async (password?: string): Promise<OwnerOutcome> => {
    setBusy(true)
    setServerErrors({})
    setFormError(null)
    try {
      const base = { name, timeout: d.timeout.trim() || undefined, model: d.model.trim() || undefined }
      const params: NodeSetJudgeBackendParams =
        d.kind === 'agent'
          ? { ...base, kind: 'agent', agent: d.agent }
          : {
              ...base,
              kind: 'api',
              format: d.format,
              base_url: d.baseUrl.trim() || undefined,
              api_key: d.apiKey.trim() || undefined,
              max_output_tokens: d.maxOutputTokens.trim() ? Number(d.maxOutputTokens.trim()) : undefined,
              effort: d.format === 'anthropic' && d.effort ? (d.effort as JudgeEffort) : undefined,
              ...(password !== undefined ? { password } : {}),
            }
      applyJudgeSummary(nodeId, await rpc().request<JudgeInfo>(nodeId, 'node.set_judge_backend', params))
      toast.success(t(creating ? 'judgeBackends.created' : 'judgeBackends.updated', { name }))
      onClose()
      return 'done'
    } catch (e) {
      const owner = ownerFailure(e)
      if (owner) {
        setOwnerPrompt(owner)
        return owner
      }
      setOwnerPrompt(null)
      if (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'invalid' && e.field && e.reason) setServerErrors({ [e.field]: e.reason })
      else if (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'forbidden' && (e.reason === 'local_backend' || e.reason === 'env_override')) setFormError(t(e.reason === 'local_backend' ? 'judgeBackends.errors.localBackend' : 'judgeBackends.errors.envOverride'))
      else setFormError(describeError(e, t))
      return 'done'
    } finally {
      setBusy(false)
    }
  }

  const onSubmit = (e: FormEvent): void => {
    e.preventDefault()
    setTouched(true)
    if (Object.keys(problems).length > 0) return
    void submit()
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()} title={creating ? t('judgeBackends.formCreate') : t('judgeBackends.formEdit', { name })} description={d.kind === 'agent' ? t('judgeBackends.agentBody') : t('judgeBackends.apiBody')} closeLabel={t('common.close')} size="lg" testId="judge-form">
      <form className="space-y-3" onSubmit={onSubmit} noValidate>
        {creating ? (
          <Field label={t('judgeBackends.name')} htmlFor="judge-name" hint={t('judgeBackends.nameHint')} error={shown('name')}>
            <Input id="judge-name" data-testid="judge-name" value={d.name} maxLength={40} autoComplete="off" onChange={(e) => set({ name: e.target.value })} />
          </Field>
        ) : null}
        {creating ? (
          <Segmented
            value={d.kind}
            onChange={(kind) => set({ kind })}
            ariaLabel={t('judgeBackends.kind')}
            fill
            testId="judge-kind"
            options={[
              { value: 'agent', label: t('judgeBackends.kindAgentLong'), testId: 'judge-kind-agent' },
              { value: 'api', label: t('judgeBackends.kindApiLong'), testId: 'judge-kind-api' },
            ]}
          />
        ) : null}

        {d.kind === 'agent' ? (
          <>
            <Field label={t('judgeBackends.agent')} htmlFor="judge-agent" hint={candidates.length === 0 ? undefined : t('judgeBackends.agentHint')} error={shown('agent') ?? (candidates.length === 0 ? t('judgeBackends.noOneshotAgents') : undefined)}>
              <Select id="judge-agent" data-testid="judge-agent" value={d.agent} disabled={candidates.length === 0} onValueChange={(next) => (setCustom(false), set({ agent: next, model: '' }))}>
                {candidates.map((a) => (
                  <SelectOption key={a.id} value={a.id}>
                    {a.status === 'ready' ? a.label : t('judgeBackends.agentNotReady', { agent: a.label })}
                  </SelectOption>
                ))}
                {d.agent && !candidates.some((a) => a.id === d.agent) ? <SelectOption value={d.agent}>{d.agent}</SelectOption> : null}
              </Select>
            </Field>
            <Field label={t('judgeBackends.model')} htmlFor="judge-model" hint={t('judgeBackends.modelHintAgent')} error={shown('model')}>
              <div className="space-y-2">
                {models.length > 0 ? (
                  <Select id="judge-model" data-testid="judge-model-select" value={custom ? CUSTOM_MODEL : d.model} onValueChange={(next) => (next === CUSTOM_MODEL ? (setCustom(true), set({ model: '' })) : (setCustom(false), set({ model: next })))}>
                    <SelectOption value="">{t('judgeBackends.modelDefault')}</SelectOption>
                    {models.map((m) => (
                      <SelectOption key={m.id} value={m.id}>
                        {m.label || m.id}
                      </SelectOption>
                    ))}
                    <SelectOption value={CUSTOM_MODEL}>{t('judgeBackends.modelCustom')}</SelectOption>
                  </Select>
                ) : null}
                {models.length === 0 || custom ? <Input id={models.length === 0 ? 'judge-model' : undefined} data-testid="judge-model" aria-label={t('judgeBackends.model')} value={d.model} autoComplete="off" placeholder={t('judgeBackends.modelDefault')} onChange={(e) => set({ model: e.target.value })} /> : null}
              </div>
            </Field>
          </>
        ) : (
          <>
            <Field label={t('judgeBackends.format')} hint={t('judgeBackends.formatHint')} error={shown('format')}>
              <Segmented
                value={d.format}
                onChange={(format) => set({ format })}
                ariaLabel={t('judgeBackends.format')}
                testId="judge-format"
                options={[
                  { value: 'anthropic', label: 'Anthropic', testId: 'judge-format-anthropic' },
                  { value: 'openai', label: 'OpenAI', testId: 'judge-format-openai' },
                ]}
              />
            </Field>
            <Field label={t('judgeBackends.baseUrl')} htmlFor="judge-base-url" hint={creating ? t('judgeBackends.baseUrlHint') : t('judgeBackends.baseUrlHintEdit')} error={shown('base_url')}>
              <Input id="judge-base-url" data-testid="judge-base-url" type="url" inputMode="url" autoComplete="off" placeholder="https://" value={d.baseUrl} onChange={(e) => set({ baseUrl: e.target.value })} />
            </Field>
            <Field label={t('judgeBackends.model')} htmlFor="judge-model" error={shown('model')}>
              <Input id="judge-model" data-testid="judge-model" autoComplete="off" value={d.model} onChange={(e) => set({ model: e.target.value })} />
            </Field>
            <Field label={t('judgeBackends.apiKey')} htmlFor="judge-api-key" hint={creating ? t('judgeBackends.apiKeyHint') : t('judgeBackends.apiKeyHintEdit')} error={shown('api_key')}>
              <Input id="judge-api-key" data-testid="judge-api-key" type="password" {...nodePasswordInputProps} value={d.apiKey} onChange={(e) => set({ apiKey: e.target.value })} />
            </Field>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label={t('judgeBackends.maxTokens')} htmlFor="judge-max-tokens" error={shown('max_output_tokens')}>
                <Input id="judge-max-tokens" data-testid="judge-max-tokens" type="number" inputMode="numeric" min={1} value={d.maxOutputTokens} onChange={(e) => set({ maxOutputTokens: e.target.value })} />
              </Field>
              {d.format === 'anthropic' ? (
                <Field label={t('judgeBackends.effort')} htmlFor="judge-effort" error={shown('effort')}>
                  <Select id="judge-effort" data-testid="judge-effort" value={d.effort} onValueChange={(next) => set({ effort: next })}>
                    <SelectOption value="">{t('judgeBackends.effortDefault')}</SelectOption>
                    {EFFORTS.map((x) => (
                      <SelectOption key={x} value={x}>
                        {x}
                      </SelectOption>
                    ))}
                  </Select>
                </Field>
              ) : null}
            </div>
            <p className="rounded-md border border-border bg-bg-subtle p-3 text-xs text-fg-muted" data-testid="judge-api-notice">
              {t('judgeBackends.apiNotice')}
            </p>
          </>
        )}

        <Field label={t('judgeBackends.timeout')} htmlFor="judge-timeout" hint={t('judgeBackends.timeoutHint')} error={shown('timeout')}>
          <Input id="judge-timeout" data-testid="judge-timeout" className="w-28" autoComplete="off" placeholder="2m" value={d.timeout} onChange={(e) => set({ timeout: e.target.value })} />
        </Field>
        {!creating && backend?.timeout_ms == null ? <p className="text-xs text-fg-subtle" data-testid="judge-edit-note">{t('judgeBackends.editNote')}</p> : null}
        {formError ? (
          <p className="text-sm text-danger" role="alert" data-testid="judge-form-error">
            {formError}
          </p>
        ) : null}
        <div className="flex justify-end gap-2 pt-1">
          <Button variant="outline" onClick={onClose} disabled={busy}>
            {t('common.cancel')}
          </Button>
          <Button type="submit" variant="primary" loading={busy} disabled={d.kind === 'agent' && candidates.length === 0} data-testid="judge-save">
            {t('common.save')}
          </Button>
        </div>
      </form>
      <OwnerPasswordDialog nodeId={nodeId} failure={ownerPrompt} onClose={() => setOwnerPrompt(null)} onSubmit={submit} description={t('judgeBackends.ownerBody')} />
    </Dialog>
  )
}
