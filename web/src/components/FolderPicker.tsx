import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { ArrowUp, Check, ChevronRight, Folder, FolderOpen, GitBranch } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { LinkBlock, WorkspaceBrowseResult } from '@/protocol'
import { browseFolders } from '@/features/workspace/actions'
import { baseName, crumbsFor } from '@/features/workspace/paths'
import { describeError, describeErrorIn } from '@/lib/errors'
import { isImeKey } from '@/lib/ime'
import { useNodeParam } from '@/lib/nav'
import { managedSuffix, remoteSettings } from '@/lib/remoteSettings'
import { useNodes } from '@/stores/nodes'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Input } from '@/ui/Field'
import { Card, Chip, Spinner, Switch } from '@/ui/Misc'
import { Select, SelectOption } from '@/ui/Select'

export interface FolderPickerProps {
  nodeId: string
  /** 已选的目录（绝对路径）。 */
  selected: string | null
  onSelect: (path: string) => void
  /** 第一次 `workspace.browse` 就返回 `forbidden`（`link_roots` 为空）：整个功能在这个节点上不可用。 */
  onUnavailable?: () => void
  /** 点「打开节点设置」离开当前页面之前（外面的对话框要关掉）。 */
  onLeave?: () => void
}

/**
 * 「已有目录」选择器（ADR-33）：由 `workspace.browse` 驱动。
 * 面包屑 / 上一级 / root 切换 / 子目录列表 / 显示隐藏目录 / 粘贴路径再前往；
 * 点目录名进入，点「选择」选中（`linkable = false` 的不给选择按钮，但能进入）。
 * 注意：它常被放在 `<form>` 里，所以自己不用 `<form>`（嵌套是非法的），路径框的回车自己处理。
 */
export function FolderPicker({ nodeId, selected, onSelect, onUnavailable, onLeave }: FolderPickerProps) {
  const { t } = useTranslation()
  const nodeParam = useNodeParam(nodeId)
  // 能在 Web UI 里改「可以关联的目录」的节点：说明指向节点设置；旧节点只能在配置文件里改
  const info = useNodes((s) => s.byId[nodeId]?.info)
  const managed = managedSuffix(info)
  const [result, setResult] = useState<WorkspaceBrowseResult | null>(null)
  const [loading, setLoading] = useState(true)
  const [showHidden, setShowHidden] = useState(false)
  const [pathInput, setPathInput] = useState('')
  // 浏览中的失败（越界、不存在…）：留在当前目录，只显示一行错误
  const [error, setError] = useState<string | null>(null)
  // 受保护目录（拒绝表 / anycon 数据目录）被 daemon 拒绝进入：这是预期内的，不是故障，样式不一样
  const [errorKind, setErrorKind] = useState<'error' | 'protected'>('error')
  // 点进去被拒绝过的目录：协议里没有「能不能进入」的标记（拒绝表目录本身进不去，只是包含它们的上级可以进），
  // 所以先让用户点一次，被拒之后这一行就不再提供「打开」
  const [refused, setRefused] = useState<ReadonlySet<string>>(() => new Set())
  const resultRef = useRef<WorkspaceBrowseResult | null>(null)
  // 第一次就失败：没有可显示的目录
  const [unavailable, setUnavailable] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)
  const seq = useRef(0)
  const crumbsRef = useRef<HTMLElement>(null)
  const unavailableCb = useRef(onUnavailable)
  const managedRef = useRef(managed)
  const reasonId = useId()
  useEffect(() => {
    unavailableCb.current = onUnavailable
    managedRef.current = managed
  })

  const load = useCallback(
    async (path: string | undefined, hidden: boolean): Promise<void> => {
      const n = ++seq.current
      setLoading(true)
      try {
        const res = await browseFolders(nodeId, path, hidden)
        if (n !== seq.current) return
        resultRef.current = res
        setResult(res)
        setPathInput(res.path)
        setError(null)
        setLoadError(null)
        setUnavailable(false)
      } catch (e) {
        if (n !== seq.current) return
        // 系统不让 anycon 读这个目录（`permission_denied`，macOS 的隐私授权）是另一回事：目录在允许的范围里
        const forbidden = e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'forbidden' && e.reason !== 'permission_denied'
        if (path === undefined && forbidden) {
          // 不带路径的 browse 被拒：link_roots 是空的，这个功能整体不可用
          setUnavailable(true)
          resultRef.current = null
          setResult(null)
          unavailableCb.current?.()
        } else {
          // 点的是列表里一个受保护的目录（系统 / 凭证 / anycon 数据目录）被拒：直接说明它是受保护的目录
          const hit = forbidden && path !== undefined ? resultRef.current?.entries.find((x) => x.path === path) : undefined
          if (hit && (hit.blocked === 'sensitive' || hit.blocked === 'data_dir')) {
            setRefused((prev) => new Set(prev).add(hit.path))
            setError(t(`folderPicker.errors.protected_${hit.blocked}`, { name: hit.name }))
            setErrorKind('protected')
          } else {
            setError(describeErrorIn(e, t, 'folderPicker.errors', managedRef.current))
            setErrorKind('error')
          }
          setLoadError(describeError(e, t))
        }
      } finally {
        if (n === seq.current) setLoading(false)
      }
    },
    [nodeId, t],
  )

  useEffect(() => {
    void load(undefined, false)
    return () => {
      seq.current += 1
    }
  }, [load])

  // 面包屑很长时（手机）保持最后一段可见
  useEffect(() => {
    const el = crumbsRef.current
    if (el) el.scrollLeft = el.scrollWidth
  }, [result?.path])

  if (unavailable) {
    return (
      <Card tone="warning" className="p-3" testId="folder-picker-unavailable">
        <div role="status" className="space-y-1 text-sm">
          <p className="font-medium">{t('folderPicker.unavailableTitle')}</p>
          <p className="text-fg-muted">{t(`folderPicker.unavailableBody${managed}`)}</p>
          {remoteSettings(info) ? (
            <Link to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'workspace' }} onClick={onLeave} className="inline-block text-accent-text hover:underline" data-testid="folder-picker-settings-link">
              {t('folderPicker.openSettings')}
            </Link>
          ) : null}
        </div>
      </Card>
    )
  }
  if (!result) {
    return loadError ? (
      <div className="space-y-2" data-testid="folder-picker-error">
        <p role="alert" className="text-sm text-danger">
          {loadError}
        </p>
        <Button variant="outline" size="sm" onClick={() => void load(undefined, showHidden)}>
          {t('folderPicker.retry')}
        </Button>
      </div>
    ) : (
      <div className="flex items-center gap-2 py-6 text-sm text-fg-muted" data-testid="folder-picker-loading">
        <Spinner /> {t('folderPicker.loading')}
      </div>
    )
  }

  const go = (): void => {
    const p = pathInput.trim()
    if (p && !loading) void load(p, showHidden)
  }
  // 不能关联的原因（`blocked`）；daemon 以后加了新的原因也有兜底文案
  const blockedText = (b: LinkBlock): string => t(`folderPicker.blocked.${b}${managed}`, { defaultValue: t(`folderPicker.blocked.${b}`, { defaultValue: t('folderPicker.cannotLinkHint') }) })
  const crumbs = crumbsFor(result.path, result.roots)
  const currentRoot = crumbs[0]?.path ?? result.path
  const currentSelected = selected !== null && selected === result.path

  return (
    <div className="space-y-3" role="group" aria-label={t('folderPicker.label')} data-testid="folder-picker">
      <div className="flex gap-2">
        <Input
          value={pathInput}
          onChange={(e) => setPathInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              // 外层常是 <form>：回车不能提交它。输入法确认候选的回车也照样拦下，但不前往
              e.preventDefault()
              if (!isImeKey(e)) go()
            }
          }}
          enterKeyHint="go"
          aria-label={t('folderPicker.path')}
          placeholder={t('folderPicker.pathPlaceholder')}
          data-testid="folder-path"
          className="font-mono text-xs"
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
        />
        <Button variant="outline" onClick={go} disabled={!pathInput.trim() || loading} data-testid="folder-go">
          {t('folderPicker.go')}
        </Button>
      </div>

      <div className="flex items-center gap-1.5">
        <Button variant="outline" size="icon" aria-label={t('folderPicker.up')} title={t('folderPicker.up')} disabled={!result.parent || loading} onClick={() => result.parent && void load(result.parent, showHidden)} data-testid="folder-up">
          <ArrowUp className="size-4" />
        </Button>
        {result.roots.length > 1 ? (
          <Select
            aria-label={t('folderPicker.roots')}
            value={currentRoot}
            onValueChange={(next) => void load(next, showHidden)}
            disabled={loading}
            className="w-auto max-w-[45%] shrink-0 font-mono text-xs"
            data-testid="folder-roots"
          >
            {result.roots.map((r) => (
              <SelectOption key={r} value={r}>
                {r}
              </SelectOption>
            ))}
            {result.roots.includes(currentRoot) ? null : <SelectOption value={currentRoot}>{currentRoot}</SelectOption>}
          </Select>
        ) : null}
        {/* 横向滚动的容器会裁掉画在外面的焦点环：面包屑按钮的焦点环画在里面 */}
        <nav ref={crumbsRef} aria-label={t('common.breadcrumb')} className="scroll-thin min-w-0 flex-1 overflow-x-auto" data-testid="folder-crumbs">
          <ol className="flex w-max items-center text-sm">
            {crumbs.map((c, i) => {
              const last = i === crumbs.length - 1
              return (
                <li key={c.path} className="flex items-center">
                  {i > 0 ? <ChevronRight className="size-3.5 shrink-0 text-fg-subtle" aria-hidden /> : null}
                  {last ? (
                    <span aria-current="page" className="px-1.5 py-1 font-medium" title={c.path}>
                      {c.label}
                    </span>
                  ) : (
                    <button type="button" className="rounded-md px-1.5 py-1 text-fg-muted hover:bg-bg-hover hover:text-fg focus-visible:-outline-offset-2 disabled:opacity-50" onClick={() => void load(c.path, showHidden)} disabled={loading} title={c.path} data-testid="folder-crumb">
                      {c.label}
                    </button>
                  )}
                </li>
              )
            })}
          </ol>
        </nav>
      </div>

      <div className="flex items-center gap-2 rounded-md border border-border bg-bg-subtle px-3 py-2" data-testid="folder-current" data-path={result.path} data-linkable={result.linkable} data-blocked={result.blocked ?? ''} data-selected={currentSelected}>
        <FolderOpen className="size-4 shrink-0 text-accent-text" aria-hidden />
        <div className="min-w-0 flex-1">
          <p className="text-xs text-fg-muted">{t('folderPicker.current')}</p>
          <p className="truncate text-sm font-medium" title={result.path}>
            {baseName(result.path) || result.path}
          </p>
          {result.project ? (
            <span id={reasonId}>
              <Chip tone="accent">{t('folderPicker.inProject', { name: result.project })}</Chip>
            </span>
          ) : !result.linkable ? (
            // 不能选的原因写在这里（不只放在按钮的悬停提示里：键盘、触屏和读屏都看不到悬停提示），按钮用 aria-describedby 指向它
            <p id={reasonId} className="text-xs text-fg-muted" data-testid="folder-current-blocked">
              {result.blocked ? blockedText(result.blocked) : t('folderPicker.cannotLinkCurrent')}
            </p>
          ) : null}
        </div>
        <Button
          size="sm"
          variant={currentSelected ? 'primary' : 'outline'}
          disabled={!result.linkable}
          title={result.linkable ? undefined : result.blocked ? blockedText(result.blocked) : t('folderPicker.cannotLinkCurrent')}
          aria-describedby={result.linkable ? undefined : reasonId}
          onClick={() => onSelect(result.path)}
          icon={currentSelected ? <Check className="size-4" /> : undefined}
          data-testid="folder-select-current"
        >
          {currentSelected ? t('folderPicker.selected') : t('folderPicker.selectCurrent')}
        </Button>
      </div>

      <div className="flex items-center justify-between gap-2">
        <label htmlFor="folder-hidden" className="text-sm">
          {t('folderPicker.showHidden')}
        </label>
        <Switch
          id="folder-hidden"
          label={t('folderPicker.showHidden')}
          checked={showHidden}
          disabled={loading}
          onCheckedChange={(v) => {
            setShowHidden(v)
            void load(result.path, v)
          }}
        />
      </div>

      {/* 列表自己滚动，会裁掉画在外面的焦点环：进入目录的整行按钮画在里面，「选择」按钮上下各留 4px，焦点环只往外 3px */}
      <ul className={cn('scroll-thin max-h-64 divide-y divide-border overflow-y-auto rounded-md border border-border', loading && 'opacity-60')} aria-busy={loading} data-testid="folder-list">
        {result.entries.length === 0 ? (
          <li className="px-3 py-4 text-center text-sm text-fg-muted" data-testid="folder-empty">
            {t('folderPicker.empty')}
          </li>
        ) : null}
        {result.entries.map((e) => {
          const isSelected = selected === e.path
          const noEnter = refused.has(e.path)
          return (
            <li key={e.path} className={cn('flex items-stretch', isSelected && 'bg-accent-subtle')} data-testid="folder-entry" data-name={e.name} data-path={e.path} data-linkable={e.linkable} data-blocked={e.blocked ?? ''} data-refused={noEnter} data-project={e.project ?? ''} data-selected={isSelected}>
              <button
                type="button"
                onClick={() => void load(e.path, showHidden)}
                disabled={loading || noEnter}
                className={cn('flex min-h-11 min-w-0 flex-1 items-center gap-2 px-3 py-2 text-left text-sm hover:bg-bg-hover focus-visible:-outline-offset-2 disabled:hover:bg-transparent', !e.linkable && 'text-fg-muted', (e.project || noEnter) && 'opacity-60')}
                data-testid="folder-enter"
              >
                <Folder className="size-4 shrink-0 text-fg-subtle" aria-hidden />
                <span className="min-w-0 flex-1">
                  <span className="block truncate">{e.name}</span>
                  {e.blocked && !e.project ? (
                    <span className="block text-xs text-fg-muted" data-testid="folder-blocked-reason">
                      {blockedText(e.blocked)}
                    </span>
                  ) : !e.linkable && !e.project ? (
                    // 没给具体原因（旧 daemon）：写笼统的原因，同样是看得见的文字
                    <span className="block text-xs text-fg-muted" data-testid="folder-unlinkable">
                      {t('folderPicker.cannotLinkHint')}
                    </span>
                  ) : null}
                </span>
                {e.git ? (
                  <Chip icon={<GitBranch className="size-3" aria-hidden />} testId="folder-git">
                    {t('folderPicker.git')}
                  </Chip>
                ) : null}
                {e.project ? (
                  <Chip tone="accent" testId="folder-project">
                    {t('folderPicker.inProject', { name: e.project })}
                  </Chip>
                ) : null}
                {noEnter ? null : <ChevronRight className="size-4 shrink-0 text-fg-subtle" aria-hidden />}
              </button>
              {e.linkable ? (
                <Button size="sm" variant={isSelected ? 'primary' : 'outline'} className="mx-1.5 min-h-control self-center focus-visible:outline-offset-1" aria-pressed={isSelected} aria-label={t('folderPicker.selectNamed', { name: e.name })} onClick={() => onSelect(e.path)} disabled={loading} icon={isSelected ? <Check className="size-4" /> : undefined} data-testid="folder-select">
                  {isSelected ? t('folderPicker.selected') : t('folderPicker.select')}
                </Button>
              ) : null}
            </li>
          )
        })}
      </ul>
      {result.truncated ? (
        <p className="text-xs text-fg-muted" data-testid="folder-truncated">
          {t('folderPicker.truncated')}
        </p>
      ) : null}
      {error ? (
        errorKind === 'protected' ? (
          // 预期内的拒绝（受保护的目录）：说明原因，不用红色的错误样式
          <p role="status" className="text-sm text-fg-muted" data-testid="folder-error" data-kind="protected">
            {error}
          </p>
        ) : (
          <p role="alert" className="text-sm text-danger" data-testid="folder-error" data-kind="error">
            {error}
          </p>
        )
      ) : null}
    </div>
  )
}
