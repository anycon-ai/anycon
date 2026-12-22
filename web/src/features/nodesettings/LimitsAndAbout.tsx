import { useEffect, useId, useState, type ReactNode } from 'react'
import { ChevronRight, CircleArrowUp, CircleCheck, Loader2, TriangleAlert } from 'lucide-react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { NodeInfo, NodeStats, NodeUpdateChanged, NodeUpdateStatus, UpdateReason } from '@/protocol'
import { useRemoveNode } from '@/api/queries'
import { describeError } from '@/lib/errors'
import { applyUpdateChanged } from '@/features/sync/notifications'
import { RpcCallError } from '@/transport/rpcClient'
import { formatBytes, formatDateTime, formatDuration, formatRelative } from '@/lib/format'
import { cleanHintText } from '@/lib/hint'
import { warnOnError } from '@/lib/log'
import { unreachableText } from '@/lib/unreachable'
import type { NodeConnState } from '@/transport/connection'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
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
  const os = info?.os
  const osVersion = os?.version && !os.name.endsWith(` ${os.version}`) ? os.version : undefined
  return (
    <div className="space-y-6">
      <Card className="divide-y divide-border" testId="node-about">
        <AboutRow label={t('nodeSettings.aboutName')}>{entry.name}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutVersion')}>{info ? `v${info.version}` : '—'}</AboutRow>
        <AboutRow label={t('nodeSettings.aboutProtocol')}>{info?.protocol_version ?? '—'}</AboutRow>
        <AboutRow label={t(os ? 'nodeSettings.aboutSystem' : 'nodeSettings.aboutPlatform')}>
          {os ? (
            <>
              {[os.name, osVersion, os.arch].map((part) => cleanHintText(part)).filter(Boolean).join(' · ')}
              {os.daemon_arch ? (
                <div className="text-xs text-fg-subtle">{t('nodeSettings.aboutDaemonArch', { arch: cleanHintText(os.daemon_arch) })}</div>
              ) : null}
            </>
          ) : (info?.platform ?? '—')}
        </AboutRow>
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
        <UpdateRow info={info} nodeId={nodeId} conn={entry.conn} />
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
function UpdateRow({ info, nodeId, conn }: { info: NodeInfo | undefined; nodeId: string; conn: NodeConnState }) {
  const { t, i18n } = useTranslation()
  const online = conn === 'ready'
  const u = validUpdate(info)
  const status = info?.update
  const [pending, setPending] = useState(false)
  const [checking, setChecking] = useState(false)
  const [autoOpen, setAutoOpen] = useState(false)
  const autoId = useId()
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
  const installable = !!u && managed && !!status?.remote && !blocked
  const phase = status?.phase
  const phaseText = (): string =>
    t(`nodeSettings.update.phases.${phase}`, { version: status?.version, defaultValue: t('nodeSettings.update.phases.unknown') })
  // 主状态按优先级：进行中 / 失败的阶段 > 有已知新版 > 已是最新（检查过或刚更新完）> 诚实的「没有已知新版」
  let main: { icon: ReactNode; text: string; testId?: string }
  if (phase && phase !== 'idle' && phase !== 'updated') {
    const icon = busy ? (
      <Loader2 className="size-4 shrink-0 animate-spin text-fg-subtle" aria-hidden />
    ) : phase === 'failed' || phase === 'rolled_back' ? (
      <TriangleAlert className="size-4 shrink-0 text-warning" aria-hidden />
    ) : null
    main = { icon, text: phaseText() }
  } else if (u) {
    main = { icon: <CircleArrowUp className="size-4 shrink-0 text-accent-text" aria-hidden />, text: t('nodeSettings.update.availableShort', { version: u.latest }), testId: 'node-update' }
  } else if (status && !info?.update_available && ((!status.check_disabled && status.last_check_ms) || phase === 'updated')) {
    const version = phase === 'updated' ? status.version : info?.version
    main = { icon: <CircleCheck className="size-4 shrink-0 text-success" aria-hidden />, text: version ? t('nodeSettings.update.upToDateVersion', { version }) : t('nodeSettings.update.upToDate') }
  } else {
    main = { icon: null, text: t('nodeSettings.update.noKnownRelease') }
  }
  // 刚检查过 / 几分钟前 / 超过 30 天 formatRelative 退回日期：三种说法各自通顺（中文「现在检查」会被读成祈使句）
  const checkedText = (ms: number): string => {
    const age = Math.abs(ms - Date.now())
    if (age < 45_000) return t('nodeSettings.update.checkedJustNow')
    if (age >= 30 * 86_400_000) return t('nodeSettings.update.checkedOn', { date: formatRelative(ms, i18n.language) })
    return t('nodeSettings.update.checkedAgo', { time: formatRelative(ms, i18n.language) })
  }
  const meta: ReactNode[] = []
  if (u) {
    meta.push(
      <a key="notes" href={u.url} target="_blank" rel="noopener noreferrer" className="font-medium text-accent-text hover:underline" data-testid="node-update-link">
        {t('nodeSettings.updateReleaseNotes')}
      </a>,
    )
  }
  if (status?.last_check_ms) {
    meta.push(
      <span key="checked" data-testid="node-update-last-check">
        {checkedText(status.last_check_ms)}
      </span>,
    )
  }
  const autoCommand = status ? `anycon config set update.auto ${status.auto ? 'false' : 'true'}` : ''
  return (
    <AboutRow label={t('nodeSettings.aboutUpdate')} wide>
      <div className="space-y-1.5">
        <div className="flex min-h-8 flex-wrap items-center gap-x-3 gap-y-2">
          <div className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1" aria-live="polite">
            <span className="inline-flex items-center gap-1.5 font-medium" data-testid={main.testId}>
              {main.icon}
              {main.text}
            </span>
            {/* 窄屏：附加信息整组换到第二行，行首不留分隔点 */}
            {meta.length > 0 ? (
              <span className="inline-flex flex-wrap items-center gap-x-1.5 text-fg-muted max-sm:basis-full">
                {meta.map((m, i) => (
                  <span key={i} className="inline-flex items-center gap-1.5">
                    <span aria-hidden className={cn(i === 0 && 'max-sm:hidden')}>
                      ·
                    </span>
                    {m}
                  </span>
                ))}
              </span>
            ) : null}
          </div>
          {canCheck || installable ? (
            <div className="ml-auto flex flex-wrap items-center gap-2">
              {canCheck ? (
                <Button variant="outline" size="sm" loading={checking} disabled={!online || checking} onClick={() => void check()} data-testid="node-update-check">
                  {t(checking ? 'nodeSettings.update.checking' : 'nodeSettings.update.check')}
                </Button>
              ) : null}
              {/* 只在这里装得了的时候才画；暂时不能点（节点离线、进行中、请求中）是禁用，原因在下面各行里 */}
              {installable ? (
                <Button variant="primary" size="sm" loading={pending} disabled={!online || busy || pending} onClick={() => void install()} data-testid="node-update-install">
                  {t('nodeSettings.update.install')}
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>
        {status ? (
          <div className="space-y-1.5 text-fg-muted">
            {/* 原因和离线说明也是进度的一部分，同样播报；按钮和命令不在 live 区里 */}
            <div aria-live="polite" className="space-y-1.5 empty:hidden">
              {status.reason ? <p>{reasonText(status.reason)}</p> : null}
              {busy && !online ? <p>{unreachableText(t, conn, 'nodeSettings.update.offlineProgress')}</p> : null}
            </div>
            {status.last_rollback && status.phase !== 'rolled_back' ? (
              <p className="text-warning">
                {t('nodeSettings.update.lastRollback', {
                  version: status.last_rollback.version,
                  reason: reasonText(status.last_rollback.reason),
                })}
              </p>
            ) : null}
            {/* 自动安装只对安装脚本装的节点起作用；开关不能远程改（daemon.md § 24.3），折叠着给出在机器上要运行的命令 */}
            {managed ? (
              <div data-testid="node-update-auto">
                <span className="inline-flex flex-wrap items-center gap-x-2">
                  {t(status.auto ? 'nodeSettings.update.autoOnShort' : 'nodeSettings.update.autoOffShort')}
                  <button
                    type="button"
                    className="inline-flex items-center gap-0.5 rounded-sm text-xs text-fg-muted hover:text-fg"
                    aria-expanded={autoOpen}
                    aria-controls={autoId}
                    onClick={() => setAutoOpen((v) => !v)}
                    data-testid="node-update-auto-toggle"
                  >
                    <ChevronRight className={cn('size-3.5 transition-transform', autoOpen && 'rotate-90')} aria-hidden />
                    {t('nodeSettings.update.autoHow')}
                  </button>
                </span>
                <div id={autoId} hidden={!autoOpen}>
                  <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1">
                    {t('nodeSettings.update.runOnMachine')}
                    <MachineCommand command={autoCommand} />
                  </div>
                </div>
              </div>
            ) : (
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                {t(`nodeSettings.update.managedBy.${status.managed_by}`, { defaultValue: t('nodeSettings.update.managedBy.unknown') })}
                {command ? <MachineCommand command={command} /> : null}
              </div>
            )}
            {managed && !status.remote ? (
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1" data-testid="node-update-remote-off">
                {t('nodeSettings.update.remoteOff')}
                <MachineCommand command="anycon config set update.remote true" />
              </div>
            ) : null}
            {blocked ? <p>{t('nodeSettings.update.reasons.already_rolled_back')}</p> : null}
            {status.check_disabled ? (
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1" data-testid="node-update-check-off">
                {t('nodeSettings.update.checkOff')}
                <MachineCommand command="anycon config set update.check true" />
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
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

/** 关于里的一行：名称在左，值在右对齐；`wide` 的行（更新）值靠左、占满剩下的宽度，里面可以放多行内容和按钮。 */
function AboutRow({ label, children, wide }: { label: string; children: React.ReactNode; wide?: boolean }) {
  if (wide) {
    return (
      <div className="flex items-start gap-4 px-4 py-3 text-sm">
        {/* 和值的第一行（min-h-8、居中）对齐 */}
        <span className="flex min-h-8 shrink-0 items-center text-fg-muted">{label}</span>
        <div className="min-w-0 flex-1">{children}</div>
      </div>
    )
  }
  return (
    <div className="flex items-center justify-between gap-4 px-4 py-3 text-sm">
      <span className="text-fg-muted">{label}</span>
      <span className="min-w-0 text-right">{children}</span>
    </div>
  )
}
