import { useCallback, useEffect, useId, useMemo, useState } from 'react'
import { ChevronRight, RefreshCw, Save } from 'lucide-react'
import { Collapsible } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, AgentListResult } from '@/protocol'
import { AgentLabel } from '@/components/AgentPicker'
import { AgentIssueCard } from '@/components/AgentIssueCards'
import { SettingsControls } from '@/components/SettingsControls'
import { resolveDefaults, type Selection } from '@/features/settings/resolve'
import { useAgentUsage } from '@/features/usage/model'
import { UsageWindows } from '@/features/usage/NodeUsage'
import { syncUsage } from '@/features/usage/sync'
import { describeError } from '@/lib/errors'
import { warnOnError } from '@/lib/log'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Card, Chip, CopyButton, type Tone } from '@/ui/Misc'
import { ConfigItemsForm } from './ConfigItemsForm'
import { AGENT_PROBE_KEY, agentKeyOf } from './limits'

const STATUS_TONE: Record<AgentInfo['status'], Tone> = {
  ready: 'success',
  loading: 'neutral',
  disabled: 'neutral',
  not_installed: 'warning',
  not_authenticated: 'warning',
  unsupported_version: 'warning',
  error: 'danger',
}

export function AgentTab({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const [busy, setBusy] = useState(false)
  const offline = entry?.conn !== 'ready'

  const refresh = async (): Promise<void> => {
    setBusy(true)
    try {
      const res = await rpc().request<AgentListResult>(nodeId, 'agent.list', { refresh: true }, 60_000)
      useNodes.getState().setAgents(nodeId, res.agents, res.etag)
      void syncUsage(nodeId, true)
    } catch (e) {
      toast.error(describeError(e, t))
    } finally {
      setBusy(false)
    }
  }

  if (!entry) return null
  // 没装的 agent 不占一张带警告的卡：收进最下面默认折叠的一组，展开才看安装命令（全都没装时展开，不然页面是空的）
  const installed = entry.agents.filter((a) => a.status !== 'not_installed')
  const missing = entry.agents.filter((a) => a.status === 'not_installed')
  return (
    <div className="space-y-4">
      <div className="flex items-center justify-between gap-3">
        <p className="text-sm text-fg-muted">{t('nodeSettings.agentsHint')}</p>
        <Button variant="outline" size="sm" icon={<RefreshCw className="size-4" />} loading={busy} disabled={offline} onClick={() => void refresh()} data-testid="agents-refresh">
          {t('nodeSettings.redetect')}
        </Button>
      </div>
      <AgentProbe nodeId={nodeId} />
      {entry.agents.length === 0 ? <p className="text-sm text-fg-subtle">{t('agent.noneDetected')}</p> : null}
      <div className="space-y-4">
        {installed.map((a) => (
          <AgentCard key={a.id} nodeId={nodeId} agent={a} offline={offline} />
        ))}
      </div>
      {missing.length > 0 ? <NotInstalled agents={missing} defaultOpen={installed.length === 0} /> : null}
    </div>
  )
}

/** 节点上没装的 agent：一行一个，名字、驱动、daemon 给的说明和安装命令（可复制）。 */
function NotInstalled({ agents, defaultOpen }: { agents: AgentInfo[]; defaultOpen: boolean }) {
  const { t } = useTranslation()
  return (
    <Collapsible.Root defaultOpen={defaultOpen} className="group/missing" data-testid="agents-not-installed">
      <Collapsible.Trigger className="flex min-h-10 items-center gap-2 rounded-md px-1 text-sm text-fg-muted hover:text-fg" data-testid="agents-not-installed-toggle">
        <ChevronRight className="size-4 shrink-0 transition-transform group-data-[state=open]/missing:rotate-90" aria-hidden />
        {t('nodeSettings.notInstalled', { count: agents.length })}
      </Collapsible.Trigger>
      <Collapsible.Content>
        <ul className="divide-y divide-border rounded-lg border border-border">
          {agents.map((a) => (
            <li key={a.id} className="space-y-1 px-4 py-3 text-sm" data-agent={a.id} data-testid="agent-missing">
              <p>
                <span className="font-medium">{a.label}</span> <span className="text-xs text-fg-subtle">· {a.driver}</span>
              </p>
              {a.issue?.message ? <p className="text-xs text-fg-muted">{a.issue.message}</p> : null}
              {a.issue?.hint ? (
                <div className="flex items-center gap-2 rounded-md bg-bg-muted px-2 py-1.5">
                  <code className="min-w-0 flex-1 overflow-x-auto font-mono text-xs whitespace-nowrap">{a.issue.hint}</code>
                  <CopyButton text={a.issue.hint} />
                </div>
              ) : null}
            </li>
          ))}
        </ul>
      </Collapsible.Content>
    </Collapsible.Root>
  )
}

function AgentCard({ nodeId, agent, offline }: { nodeId: string; agent: AgentInfo; offline: boolean }) {
  const { t } = useTranslation()
  const defaults = useNodes((s) => s.byId[nodeId]?.agentDefaults[agent.id])
  const dangerousForbidden = useNodes((s) => s.byId[nodeId]?.dangerousForbidden)
  const initial = useMemo(() => resolveDefaults(agent, [defaults], { excludeDangerous: dangerousForbidden }), [agent, defaults, dangerousForbidden])
  const [sel, setSel] = useState<Selection>(initial)
  const [busy, setBusy] = useState(false)
  useEffect(() => setSel(initial), [initial])
  const dirty = JSON.stringify(sel) !== JSON.stringify(initial)

  const save = async (): Promise<void> => {
    setBusy(true)
    const d = { model: sel.model, thinking: sel.thinking, mode: sel.mode, options: sel.options }
    try {
      await rpc().request(nodeId, 'node.set_agent_defaults', { agent: agent.id, ...d })
      useNodes.getState().setAgentDefaults(nodeId, agent.id, d)
      toast.success(t('nodeSettings.defaultsSaved'))
      // 默认值变了 → etag 也会变，顺手刷新缓存
      void rpc().request<AgentListResult>(nodeId, 'agent.list', {}).then((r) => !r.not_modified && useNodes.getState().setAgents(nodeId, r.agents, r.etag)).catch(warnOnError('refresh the agent list after saving the defaults'))
    } catch (e) {
      toast.error(describeError(e, t))
    } finally {
      setBusy(false)
    }
  }

  const key = `${nodeId}:${agent.id}`
  const collapsed = usePrefs((s) => s.agentCollapsed.includes(key))
  const setCollapsed = usePrefs((s) => s.setAgentCollapsed)
  const bodyId = useId()
  const [configDirty, setConfigDirty] = useState(false)

  return (
    <Collapsible.Root open={!collapsed} onOpenChange={(open) => setCollapsed(key, !open)}>
      <Card className="p-4" testId="agent-card">
        <div data-agent={agent.id} data-status={agent.status}>
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="min-w-0 text-base font-semibold">
              <Collapsible.Trigger className="group flex min-h-control min-w-0 items-center gap-1.5 rounded-md text-left" aria-controls={bodyId} data-testid="agent-toggle">
                <ChevronRight className="size-4 shrink-0 text-fg-muted transition-transform group-data-[state=open]:rotate-90" aria-hidden />
                <AgentLabel agent={agent} />
              </Collapsible.Trigger>
            </h3>
            <Chip tone={STATUS_TONE[agent.status]} testId="agent-status">
              {t(`agent.status.${agent.status}`)}
            </Chip>
            {agent.version ? <span className="text-xs text-fg-subtle">v{agent.version}</span> : null}
            {!agent.host ? <span className="text-xs text-fg-subtle">· {agent.driver}</span> : null}
            {/* 收起时没保存的改动（默认选项、Agent 设置）不能藏起来 */}
            {collapsed && (dirty || configDirty) ? (
              <Chip tone="warning" testId="agent-unsaved">
                {t('nodeSettings.agentUnsaved')}
              </Chip>
            ) : null}
          </div>
          {/* 用量在卡头下面，收起了也看得到：几个 agent 都收起时正好上下对着比 */}
          <AgentUsage nodeId={nodeId} agent={agent} />
          {/* 收起只是 hidden、不卸载：Radix 的 Collapsible.Content 不带 forceMount 时关着会卸载 children，「Agent 设置」
              表单里没保存的输入就丢了；带 forceMount 虽然保留 children，却不会设 hidden。所以正文自己用 hidden 藏，
              触发器的 aria-controls 也自己指过来 */}
          <div id={bodyId} hidden={collapsed} data-state={collapsed ? 'closed' : 'open'}>
            {agent.path ? <p className="mt-1 break-all font-mono text-xs text-fg-subtle">{agent.path}</p> : null}
            {agent.status !== 'ready' && (agent.status !== 'disabled' || agent.host) && agent.status !== 'loading' ? (
              <div className="mt-3">
                <AgentIssueCard agent={agent} />
              </div>
            ) : null}
            {agent.status === 'ready' ? (
              <div className="mt-4 space-y-3 border-t border-border pt-4">
                <div>
                  <h4 className="text-sm font-medium">{t('nodeSettings.defaultsTitle')}</h4>
                  <p className="text-xs text-fg-subtle">{t('nodeSettings.defaultsHint')}</p>
                </div>
                <SettingsControls agent={agent} value={sel} onChange={setSel} disabled={offline} dangerousForbidden={dangerousForbidden} customKey={key} idPrefix={`default-${agent.id}`} layout="inline" />
                <Button variant="primary" size="sm" icon={<Save className="size-4" />} loading={busy} disabled={offline || !dirty} onClick={() => void save()} data-testid="agent-defaults-save">
                  {t('nodeSettings.saveDefaults')}
                </Button>
              </div>
            ) : null}
            {!agent.host && (agent.status === 'ready' || agent.status === 'disabled') ? <AgentConfig nodeId={nodeId} agentId={agent.id} onDirtyChange={setConfigDirty} /> : null}
          </div>
        </div>
      </Card>
    </Collapsible.Root>
  )
}

/** agent 登录账号的用量窗口（全局 store 里的那份）；就绪了却没有数据时说一声，免得以为没画出来。 */
function AgentUsage({ nodeId, agent }: { nodeId: string; agent: AgentInfo }) {
  const { t } = useTranslation()
  const supported = useNodes((s) => s.byId[nodeId]?.info?.capabilities.agent_usage === true)
  const usage = useAgentUsage(nodeId, agent)
  if (usage?.length) return <UsageWindows agentId={agent.id} limits={usage} className="mt-2" />
  if (!supported || agent.host || agent.status !== 'ready') return null
  return (
    <p className="mt-2 text-xs text-fg-subtle" data-testid="agent-usage-none">
      {t('agent.noUsage')}
    </p>
  )
}

const isProbeKey = (key: string): boolean => key === AGENT_PROBE_KEY

/** 所有 agent 共用的设置（多久重新检测一次可用的 agent）：节点没列出这个键（旧 daemon）时整块不显示。 */
function AgentProbe({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation()
  const heading = useMemo(() => ({ title: t('nodeSettings.agentProbeTitle'), hint: t('nodeSettings.agentProbeHint') }), [t])
  return (
    <Card className="p-4 empty:hidden" testId="agent-probe">
      <ConfigItemsForm nodeId={nodeId} include={isProbeKey} prefix="agent-probe" embedded={heading} />
    </Card>
  )
}

/**
 * 这个 agent 在节点上的设置（`agents.<id>.*` 里白名单允许远程改的键，ADR-64）：和「限制」同一个表单，走
 * `node.get_config` / `node.set_config`。不是新会话的默认值，对它的所有会话立即生效，所以和上面分开保存。
 * 节点没列出这个 agent 的键（旧 daemon）时整块不显示。
 */
function AgentConfig({ nodeId, agentId, onDirtyChange }: { nodeId: string; agentId: string; onDirtyChange: (dirty: boolean) => void }) {
  const { t } = useTranslation()
  const include = useCallback((key: string) => agentKeyOf(key)?.agent === agentId, [agentId])
  const heading = useMemo(() => ({ title: t('nodeSettings.agentConfigTitle'), hint: t('nodeSettings.agentConfigHint') }), [t])
  return (
    <div className="mt-4 border-t border-border pt-4 empty:hidden">
      <ConfigItemsForm nodeId={nodeId} include={include} prefix={`agent-config-${agentId}`} embedded={heading} onDirtyChange={onDirtyChange} />
    </div>
  )
}
