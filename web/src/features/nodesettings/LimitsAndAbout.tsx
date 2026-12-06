import { useEffect, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { NodeInfo, NodeStats, NodeUpdateChanged, NodeUpdateStatus, UpdateReason } from '@/protocol'
import { useRemoveNode } from '@/api/queries'
import { describeError } from '@/lib/errors'
import { applyUpdateChanged } from '@/features/sync/notifications'
import { RpcCallError } from '@/transport/rpcClient'
import { formatBytes, formatDateTime, formatDuration, formatRelative } from '@/lib/format'
import { warnOnError } from '@/lib/log'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Card, CopyButton } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { LogsDialog } from './LogsDialog'

export function AboutTab({ nodeId }: { nodeId: string }) {
  const { t, i18n } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const [stats, setStats] = useState<NodeStats | null>(null)
  const [logsOpen, setLogsOpen] = useState(false)
  useEffect(() => {
    if (entry?.conn !== 'ready') return
    let cancelled = false
    void rpc()
      .request<NodeStats>(nodeId, 'node.stats', {})
      .then((s) => !cancelled && setStats(s))
      .catch(warnOnError('read the node stats'))
    return () => {
      cancelled = true
    }
  }, [nodeId, entry?.conn])
  if (!entry) return null
  const info = entry.info
  return (
    <div className="space-y-6">
      <Card className="divide-y divide-border" testId="node-about">
        <AboutRow label={t('nodeSettings.aboutName')}>{entry.name}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutVersion')}>{info ? `v${info.version}` : '—'}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutProtocol')}>{info?.protocol_version ?? '—'}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutPlatform')}>{info?.platform ?? '—'}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutNodeId')}>
          <span className="break-all font-mono text-xs">{entry.id}</span>
        </AboutRow>
        {info ? <AboutRow label={t('nodeSettings.aboutStarted')}>{formatDateTime(info.started_at_ms, i18n.language)}</AboutRow> : null}
        {stats ? (
          <>
            <AboutRow label={t('nodeSettings.aboutUptime')}>{formatDuration(stats.uptime_ms)}</AboutRow>
            <AboutRow label={t('nodeSettings.aboutDb')}>{formatBytes(stats.db_bytes)}</AboutRow>
            <AboutRow label={t('nodeSettings.aboutDisk')}>{formatBytes(stats.disk_free_bytes)}</AboutRow>
          </>
        ) : null}
        <UpdateRow info={info} nodeId={nodeId} online={entry.conn === 'ready'} />
        <div className="flex flex-wrap gap-2 px-4 py-3">
          <Button variant="outline" size="sm" disabled={entry.conn !== 'ready'} onClick={() => setLogsOpen(true)} data-testid="logs-open">
            {t('nodeSettings.logs.open')}
          </Button>
        </div>
      </Card>
      {logsOpen ? <LogsDialog nodeId={nodeId} open={logsOpen} onOpenChange={setLogsOpen} /> : null}
      <RemoveNodeCard nodeId={nodeId} name={entry.name} />
    </div>
  )
}

/** 给用户看的发布页链接只能在这个前缀下（ADR-57）；daemon 已经按版本号拼好，这里再核对一次。 */
const RELEASE_PAGE_PREFIX = 'https://github.com/anycon-ai/anycon/releases/tag/v'

/**
 * `node.info.update_available` 里能显示的部分：`latest` 是 `X.Y.Z`，链接正好是那个版本的 GitHub 发布页。
 * 不合格（旧的或出了错的 daemon）就当作没有，不显示任何来自回应的文字。
 */
function validUpdate(info: NodeInfo | undefined): { latest: string; url: string } | null {
  const u = info?.update_available
  if (!u) return null
  if (!/^(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})$/.test(u.latest)) return null
  if (u.url !== `${RELEASE_PAGE_PREFIX}${u.latest}`) return null
  return { latest: u.latest, url: u.url }
}

/**
 * 「更新」一行：节点的更新检查（ADR-57）知道有更新的版本时，显示版本号和发布页链接。没有已知新版本时写明这一点；
 * 旧 daemon 的 `node.info` 不区分「已是最新」和「检查关着」（详情在节点的 `anycon doctor` 里），新 daemon 用 `update.check_disabled` 区分。
 */
function UpdateRow({ info, nodeId, online }: { info: NodeInfo | undefined; nodeId: string; online: boolean }) {
  const { t, i18n } = useTranslation()
  const u = validUpdate(info)
  const status = info?.update
  const [pending, setPending] = useState(false)
  const [checking, setChecking] = useState(false)
  if (!u && !status) return null
  const managed = status?.managed_by === 'installer'
  const busy = status && ['downloading', 'verifying', 'waiting_for_idle', 'installing', 'rolling_back'].includes(status.phase)
  const rollback = status?.last_rollback
  const blocked = u && rollback?.version === u.latest && ['startup_failed', 'health_timeout', 'snapshot_failed'].includes(rollback.reason)
  const reasonText = (reason: UpdateReason) => {
    const key = reason === 'health_timeout' && info?.platform.startsWith('macos-') ? 'health_timeout_macos' : reason
    return t(`nodeSettings.update.reasons.${key}`, { defaultValue: t('nodeSettings.update.reasons.unknown') })
  }
  const command =
    status?.managed_by === 'homebrew'
      ? 'brew upgrade anycon'
      : status?.managed_by === 'cargo'
        ? 'cargo install --path crates/cli --locked'
        : null
  const install = async () => {
    setPending(true)
    try {
      const update = await rpc().request<NodeUpdateStatus>(nodeId, 'node.update', {})
      const nodes = useNodes.getState()
      const current = nodes.byId[nodeId]?.info
      if (current && current.update === status) nodes.patch(nodeId, { info: { ...current, update } })
    } catch (error: unknown) {
      toast.error(describeError(error, t))
    } finally {
      setPending(false)
    }
  }
  const canCheck = !!info?.capabilities.update_check && !status?.check_disabled
  const check = async () => {
    setChecking(true)
    try {
      applyUpdateChanged(nodeId, await rpc().request<NodeUpdateChanged>(nodeId, 'node.update_check', {}))
    } catch (error: unknown) {
      toast.error(error instanceof RpcCallError && error.reason ? reasonText(error.reason as UpdateReason) : describeError(error, t))
    } finally {
      setChecking(false)
    }
  }
  return (
    <AboutRow label={t('nodeSettings.aboutUpdate')}>
      {u ? (
        <span data-testid="node-update">
          {t('nodeSettings.updateAvailable', { version: u.latest })}{' '}
          <a href={u.url} target="_blank" rel="noopener noreferrer" className="font-medium text-accent-text hover:underline" data-testid="node-update-link">
            {t('nodeSettings.updateReleaseNotes')}
          </a>
        </span>
      ) : t('nodeSettings.update.noKnownRelease')}
      {status ? (
        <span className="mt-1 flex flex-col items-end gap-1">
          {/* 自动安装只对安装脚本装的节点起作用；开关不能远程改（daemon.md § 24.3），直接给出在机器上要运行的命令 */}
          {managed ? (
            <span className="flex flex-col items-end gap-1 text-fg-muted" data-testid="node-update-auto">
              {t(status.auto ? 'nodeSettings.update.autoOn' : 'nodeSettings.update.autoOff')}
              <MachineCommand command={`anycon config set update.auto ${status.auto ? 'false' : 'true'}`} />
            </span>
          ) : null}
          <span aria-live="polite">
            {status.phase !== 'idle' ? t(`nodeSettings.update.phases.${status.phase}`, {
              version: status.version,
              defaultValue: t('nodeSettings.update.phases.unknown'),
            }) : null}
            {status.reason ? <span className="block text-fg-muted">{reasonText(status.reason)}</span> : null}
            {busy && !online ? <span className="block text-fg-muted">{t('nodeSettings.update.offlineProgress')}</span> : null}
          </span>
          {status.last_rollback && status.phase !== 'rolled_back' ? (
            <span className="text-fg-muted">
              {t('nodeSettings.update.lastRollback', {
                version: status.last_rollback.version,
                reason: reasonText(status.last_rollback.reason),
              })}
            </span>
          ) : null}
          {!managed ? (
            <span className="flex flex-col items-end gap-1 text-fg-muted">
              {t(`nodeSettings.update.managedBy.${status.managed_by}`, { defaultValue: t('nodeSettings.update.managedBy.unknown') })}
              {command ? <MachineCommand command={command} /> : null}
            </span>
          ) : null}
          {managed && !status.remote ? (
            <span className="flex flex-col items-end gap-1 text-fg-muted" data-testid="node-update-remote-off">
              {t('nodeSettings.update.remoteOff')}
              <MachineCommand command="anycon config set update.remote true" />
            </span>
          ) : null}
          {blocked ? <span className="text-fg-muted">{t('nodeSettings.update.reasons.already_rolled_back')}</span> : null}
          {status.last_check_ms ? (
            <span className="text-fg-muted" data-testid="node-update-last-check">
              {t('nodeSettings.update.lastChecked', { time: formatRelative(status.last_check_ms, i18n.language) })}
            </span>
          ) : null}
          {status.check_disabled ? (
            <span className="flex flex-col items-end gap-1 text-fg-muted" data-testid="node-update-check-off">
              {t('nodeSettings.update.checkOff')}
              <MachineCommand command="anycon config set update.check true" />
            </span>
          ) : null}
          {canCheck ? (
            <Button
              variant="outline"
              size="sm"
              loading={checking}
              disabled={!online || checking}
              onClick={() => void check()}
              data-testid="node-update-check"
            >
              {t(checking ? 'nodeSettings.update.checking' : 'nodeSettings.update.check')}
            </Button>
          ) : null}
          <Button
            variant="outline"
            size="sm"
            loading={pending}
            disabled={!online || !u || !managed || !status.remote || busy || !!blocked}
            onClick={() => void install()}
            data-testid="node-update-install"
          >
            {t('nodeSettings.update.install')}
          </Button>
        </span>
      ) : null}
    </AboutRow>
  )
}

/**
 * 「移除这台节点」：机器重装了、不再用了的节点，从账号里移除并在这个浏览器里忘记它。节点离线也能做（spec/web.md § 4.8）。
 * 只是吊销和忘记：节点机器上的项目和会话历史不会被删除。
 */
function RemoveNodeCard({ nodeId, name }: { nodeId: string; name: string }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const remove = useRemoveNode()
  const [open, setOpen] = useState(false)
  return (
    <Card className="space-y-3 border-danger/40 p-4" testId="node-remove">
      <div className="space-y-1">
        <p className="text-sm font-medium">{t('nodeSettings.removeTitle')}</p>
        <p className="text-sm text-fg-muted">{t('nodeSettings.removeHint')}</p>
      </div>
      <Button variant="outline-danger" size="sm" onClick={() => setOpen(true)} data-testid="node-remove-open">
        {t('nodeSettings.remove')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen} title={t('nodeSettings.removeConfirmTitle', { name })} description={t('nodeSettings.removeConfirmBody')} closeLabel={t('common.close')}>
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setOpen(false)}>
            {t('common.cancel')}
          </Button>
          <Button
            variant="danger"
            loading={remove.isPending}
            data-testid="node-remove-confirm"
            // 用 mutateAsync：节点一忘记，这张卡片就跟着节点页一起卸载了，mutate 的回调不会再被调用
            onClick={() =>
              void remove.mutateAsync(nodeId).then(
                () => {
                  toast.success(t('nodeSettings.removed', { name }))
                  void navigate({ to: '/' })
                },
                // 失败要说出来，对话框留着可以重试
                (e: unknown) => toast.error(t('nodeSettings.removeFailed', { error: describeError(e, t) })),
              )
            }
          >
            {t('nodeSettings.remove')}
          </Button>
        </div>
      </Dialog>
    </Card>
  )
}

/** 要在节点机器上运行的一条命令：等宽显示，旁边一个复制按钮。 */
function MachineCommand({ command }: { command: string }) {
  const { t } = useTranslation()
  return (
    <span className="inline-flex max-w-full items-center gap-1 rounded-md bg-bg-muted py-0.5 pl-2 pr-0.5">
      <code className="min-w-0 overflow-x-auto whitespace-nowrap font-mono text-xs text-fg">{command}</code>
      <CopyButton text={command} iconOnly label={t('tool.copyCommand')} />
    </span>
  )
}

function AboutRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-4 px-4 py-3 text-sm">
      <span className="text-fg-muted">{label}</span>
      <span className="min-w-0 text-right">{children}</span>
    </div>
  )
}
