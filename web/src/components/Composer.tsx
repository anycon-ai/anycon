import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent, type ReactNode } from 'react'
import { ArrowUp, Paperclip, Plus, SlidersHorizontal, Square } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AttachmentRef, NodeAttachmentLimits } from '@/protocol'
import { addFiles, clearItems, hydrateFromDraft, removeItem, retryItem, type AttachContext, type AttachNotice } from '@/features/attachments/composerUploads'
import { describeAttachNotice } from '@/features/attachments/errors'
import { acceptsAttachment } from '@/features/attachments/support'
import { ComposerAttachments } from '@/features/attachments/ui/ComposerAttachments'
import { supportsFieldSizing } from '@/lib/fieldSizing'
import { isImeKey } from '@/lib/ime'
import { useIsTouch, useIsWide } from '@/lib/useMediaQuery'
import { useDrafts, type AttachmentItem } from '@/stores/drafts'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { Sheet } from '@/ui/Overlay'
import { withCommand } from '@/features/session/slashCommand'

/** 输入区的附件（ADR-35）。不传这个 prop，「＋」菜单里就没有「添加文件或照片」，粘贴 / 拖放也不处理。 */
export interface ComposerAttachmentConfig {
  nodeId: string
  /** agent 作为图片收的 mime（已经和四种图片格式取过交集，`AttachmentSupport.images`）。可以为空（agent 不原生收图；节点收任意文件时图片按普通文件传）。 */
  accept: readonly string[]
  /** 节点收任意文件（`AttachmentSupport.files`，ADR-44）：选文件框不限类型，不是图片的文件原样上传。 */
  files?: boolean
  /** 节点报的附件上限（`AttachmentSupport.limits`）：超过单个上限的文件在读之前就被拒绝。 */
  limits?: NodeAttachmentLimits
  /** 有值时「添加文件或照片」禁用并说明原因（节点不在线）。 */
  disabledReason?: string
  /** 测试注入（规整用的编解码、上传的重试间隔）。 */
  test?: Pick<AttachContext, 'codec' | 'upload'>
}

/** 交给选项栏的操作：目前只有「把斜杠命令放进草稿」（`known` 是 agent 的全部命令名，见 `withCommand`）。 */
export interface ComposerOptionsControl {
  insertCommand: (name: string, known: readonly string[]) => void
}

export interface ComposerProps {
  /** drafts store 的 key：会话 id，或新建会话用的 `new:<node>:<project>`。 */
  draftKey: string
  /** `attachments` 是上传完、当前 agent 收的附件（`blob.put_end` 的结果），没有是空数组。只有附件、没有文字也会发。 */
  onSend: (text: string, attachments: AttachmentRef[]) => void | Promise<void>
  attachments?: ComposerAttachmentConfig
  onStop?: () => void
  running?: boolean
  /** 无法发送的原因（离线创建、没有可用 agent 等）。有值时输入框仍可用，发送按钮禁用。 */
  blockedReason?: string
  /** 宽屏贴在输入框顶上的上下文栏（新建会话的项目 / 工作位置）。窄屏不显示，调用方把它们放进 `options('stacked')`。 */
  context?: ReactNode
  /** 宽屏输入框上方靠右的一小块（会话页的分支 chip）。窄屏不显示，调用方把它放进 `options('stacked')`。 */
  aside?: ReactNode
  /** 选项栏（SettingsControls）。宽屏是输入框下面的一行，窄屏收进「⚙」底部弹层（堆叠布局）。 */
  options?: (layout: 'inline' | 'stacked', ctl: ComposerOptionsControl) => ReactNode
  /** 输入框上方的额外提示（新建会话的「危险模式没被选中」等）。 */
  notice?: ReactNode
  /** 运行中输入内容会排队，显示「将在本轮结束后发送」。 */
  queueNotice?: boolean
  placeholder?: string
  autoFocus?: boolean
  /** 改变这个值会把输入框聚焦（比如从「编辑未发送消息」回填后）。 */
  focusToken?: number
  sending?: boolean
}

const MAX_ROWS = 10
const NO_ITEMS: AttachmentItem[] = []

/**
 * 输入区：圆角框里是缩略图、「＋」菜单、输入框、停止 / 发送；框上面可以贴一条上下文栏、右侧可以放一小块，框下面一行是选项。
 * 自动增高（最多 10 行）、Enter 规则、草稿持久化、运行中排队、停止。
 */
export function Composer({ draftKey, onSend, attachments: attach, onStop, running, blockedReason, context, aside, options, notice, queueNotice, placeholder, autoFocus, focusToken, sending }: ComposerProps) {
  const { t } = useTranslation()
  const ref = useRef<HTMLTextAreaElement>(null)
  const text = useDrafts((s) => s.byKey[draftKey]?.text ?? '')
  const setText = useDrafts((s) => s.setText)
  const load = useDrafts((s) => s.load)
  const enterBehavior = usePrefs((s) => s.enterBehavior)
  const wide = useIsWide()
  const touch = useIsTouch()
  const [sheet, setSheet] = useState(false)
  const stopRef = useRef<HTMLButtonElement>(null)
  const [focusEnd, setFocusEnd] = useState(0)
  const [stopArmed, setStopArmed] = useState(false)
  const items = useDrafts((s) => s.items[draftKey])
  const draftAttachments = useDrafts((s) => s.byKey[draftKey]?.attachments)
  const fileRef = useRef<HTMLInputElement>(null)
  const [dragging, setDragging] = useState(false)
  const dragDepth = useRef(0)

  useEffect(() => {
    void load(draftKey)
  }, [draftKey, load])

  const notify = useCallback((n: AttachNotice) => toast.info(describeAttachNotice(n, t)), [t])

  // 刷新后：草稿里存着传完的附件，还没有列表时用它们恢复。节点在线时顺便确认这些 blob 还在（放太久会被 daemon 回收，
  // 回收了的改走「从缓存重传」）；离线 / 还没拿到节点信息时只恢复附件条，不探
  useEffect(() => {
    if (items !== undefined || !draftAttachments?.length || !attach) return
    hydrateFromDraft(draftKey, draftAttachments, attach.disabledReason ? undefined : { draftKey, nodeId: attach.nodeId, accepted: attach.accept, files: attach.files, limits: attach.limits, notify, ...attach.test })
  }, [items, draftAttachments, draftKey, attach, notify])

  useEffect(() => {
    if (autoFocus || focusToken) ref.current?.focus()
  }, [autoFocus, focusToken])

  // 插入命令后把焦点给输入框、光标放末尾：等 React 把新值写进 textarea 之后再做；
  // 延后一个 task，是为了排在窄屏选项弹层关闭时 Radix 把焦点还给原处之后
  useEffect(() => {
    if (!focusEnd) return
    const timer = setTimeout(() => {
      const el = ref.current
      if (!el) return
      el.focus()
      const end = el.value.length
      el.setSelectionRange(end, end)
    }, 0)
    return () => clearTimeout(timer)
  }, [focusEnd])

  // 自动增高：支持 `field-sizing: content` 的浏览器由 CSS 处理（见 textarea 的 class），这里是不支持时的做法
  useLayoutEffect(() => {
    const el = ref.current
    if (!el || supportsFieldSizing()) return
    el.style.height = 'auto'
    const line = parseFloat(getComputedStyle(el).lineHeight) || 22
    const max = line * MAX_ROWS + 16
    el.style.height = `${Math.min(el.scrollHeight, max)}px`
    el.style.overflowY = el.scrollHeight > max ? 'auto' : 'hidden'
  }, [text])

  const insertCommand = (name: string, known: readonly string[]): void => {
    setText(draftKey, withCommand(text, name, known))
    setSheet(false)
    setFocusEnd((n) => n + 1)
  }
  const optionsCtl: ComposerOptionsControl = { insertCommand }

  const enterSends = enterBehavior === 'send' || (enterBehavior === 'auto' && !touch)
  const list = attach ? (items ?? NO_ITEMS) : NO_ITEMS
  const uploading = list.some((i) => i.state === 'uploading' || i.checking)
  const failed = list.some((i) => i.state === 'error')
  // 换了 agent 之后，它不收的附件（比如只收图片的 agent 遇上已经添加的文件）留在输入区里调暗，发送时不带
  const support = attach ? { images: [...attach.accept], files: !!attach.files } : null
  const unsupported = (i: AttachmentItem): boolean => i.state === 'ready' && !!i.ref && !acceptsAttachment(support, i.ref.mime)
  const readyRefs = list.flatMap((i) => (i.state === 'ready' && i.ref && !unsupported(i) ? [i.ref] : []))
  // 上传中不能发（消息得带上传完的引用）；传失败的也先处理掉（重试或移除），免得悄悄少发一个
  const attachBlock = uploading ? t('composer.attachUploading') : failed ? t('composer.attachFailedBlock') : undefined
  const canSend = (text.trim().length > 0 || readyRefs.length > 0) && !blockedReason && !sending && !attachBlock

  const submit = (): void => {
    if (!canSend) return
    const value = text.trim()
    setText(draftKey, '')
    if (attach) clearItems(draftKey)
    void onSend(value, readyRefs)
  }

  // ---- 附件：选文件 / 粘贴 / 拖放 ----
  const handleFiles = (files: File[]): void => {
    if (!attach || files.length === 0) return
    if (attach.disabledReason) return toast.info(attach.disabledReason)
    addFiles(files, { draftKey, nodeId: attach.nodeId, accepted: attach.accept, files: attach.files, limits: attach.limits, notify, ...attach.test })
  }
  const onPaste = (e: ClipboardEvent<HTMLTextAreaElement>): void => {
    if (!attach) return
    const data = e.clipboardData
    let files = Array.from(data?.files ?? [])
    if (files.length === 0) files = Array.from(data?.items ?? []).flatMap((i) => (i.kind === 'file' ? [i.getAsFile()].filter((f): f is File => f !== null) : []))
    if (files.length === 0) return
    // 同时带文字的（从 Word、网页复制）按文字粘贴
    if (data?.getData('text/plain')) return
    e.preventDefault()
    handleFiles(files)
  }
  const hasFiles = (e: DragEvent): boolean => Array.from(e.dataTransfer?.types ?? []).includes('Files')
  const onDragEnter = (e: DragEvent): void => {
    if (!attach || !hasFiles(e)) return
    e.preventDefault()
    dragDepth.current += 1
    setDragging(true)
  }
  const onDragOver = (e: DragEvent): void => {
    if (!attach || !hasFiles(e)) return
    e.preventDefault() // 不阻止的话浏览器不会触发 drop
    if (e.dataTransfer) e.dataTransfer.dropEffect = attach.disabledReason ? 'none' : 'copy'
  }
  const onDragLeave = (e: DragEvent): void => {
    if (!attach || !hasFiles(e)) return
    dragDepth.current = Math.max(0, dragDepth.current - 1)
    if (dragDepth.current === 0) setDragging(false)
  }
  const onDrop = (e: DragEvent): void => {
    if (!attach || !hasFiles(e)) return
    e.preventDefault()
    dragDepth.current = 0
    setDragging(false)
    handleFiles(Array.from(e.dataTransfer?.files ?? []))
  }

  // Esc：运行中先聚焦「停止」，再按一次确认停止（spec/web.md § 9）
  useEffect(() => {
    if (!stopArmed) return
    const id = setTimeout(() => setStopArmed(false), 4000)
    return () => clearTimeout(id)
  }, [stopArmed])
  useEffect(() => {
    if (!running) setStopArmed(false)
  }, [running])
  const onEscape = (): void => {
    if (!running || !onStop) return
    if (stopArmed) {
      setStopArmed(false)
      onStop()
    } else {
      setStopArmed(true)
      stopRef.current?.focus()
    }
  }

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>): void => {
    // 按住不放（`e.repeat`）只算第一下：长按 Esc 不能「先装填再确认停止」，长按 Enter 不能连发。
    // 输入法选词时的 Esc（取消组合）和 Enter（确认候选）属于输入法：连按两下 Esc 取消选词不能把 agent 停掉
    if (e.key === 'Escape') return e.repeat || isImeKey(e) ? undefined : onEscape()
    if (e.key !== 'Enter' || isImeKey(e)) return
    const mod = e.metaKey || e.ctrlKey
    if (enterSends ? !e.shiftKey : mod) {
      e.preventDefault()
      if (!e.repeat) submit()
    }
  }

  const sendLabel = t(running ? (queueNotice ? 'composer.queue' : 'composer.interject') : 'composer.send')
  const showQueueNotice = queueNotice && running && (text.trim() || readyRefs.length > 0)
  const queued = (className: string) =>
    showQueueNotice ? (
      <p className={cn('min-w-0 text-xs text-info', className)} data-testid="composer-queue-notice">
        {t('composer.queueNotice')}
      </p>
    ) : null

  return (
    <div className="shrink-0 bg-bg" data-testid="composer">
      <div
        className="chat-column relative pb-[calc(1.5rem+env(safe-area-inset-bottom))] pt-2"
        data-testid="composer-dropzone"
        data-dragging={dragging}
        onDragEnter={onDragEnter}
        onDragOver={onDragOver}
        onDragLeave={onDragLeave}
        onDrop={onDrop}
      >
        {dragging ? (
          <div className="pointer-events-none absolute inset-1 z-10 flex items-center justify-center rounded-2xl border-2 border-dashed border-accent bg-accent-subtle/90 text-sm font-medium text-accent-text" data-testid="composer-drop-hint">
            {attach?.disabledReason ?? (attach?.files ? t('composer.dropHintFiles') : t('composer.dropHint'))}
          </div>
        ) : null}
        {notice}
        {blockedReason ? (
          <p className="mb-1 px-1 text-xs text-warning" data-testid="composer-blocked">
            {blockedReason}
          </p>
        ) : null}
        {wide && aside ? (
          // 排队提示靠左、分支 chip 靠右，放在同一行
          <div className="mb-1 flex min-w-0 items-center justify-between gap-3 px-1">
            {queued('')}
            <div className="ml-auto flex min-w-0 items-center justify-end gap-2" data-testid="composer-aside">
              {aside}
            </div>
          </div>
        ) : (
          queued('mb-1 px-1')
        )}
        {wide && context ? (
          // 托盘比输入框窄一点、垫在它后面：输入框的圆角压住托盘的下沿
          <div className="mx-4 -mb-3 rounded-t-2xl border border-b-0 border-border bg-bg-subtle px-2 pb-3.5 pt-1" data-testid="composer-context">
            {context}
          </div>
        ) : null}
        {/* 聚焦时边框 + 1px 外环合成 2px 的实色强调色描边（对底色 ≥ 3:1） */}
        <div className="relative rounded-2xl border border-border-strong bg-bg shadow-sm transition-colors focus-within:border-accent focus-within:ring-1 focus-within:ring-accent" data-testid="composer-box">
          {attach && list.length > 0 ? <ComposerAttachments nodeId={attach.nodeId} items={list} unsupported={unsupported} onRemove={(id) => removeItem(draftKey, attach.nodeId, id)} onRetry={(id) => retryItem(draftKey, id)} /> : null}
          <div className="flex items-end gap-1 p-2">
            {!wide && options ? (
              <Button variant="ghost" size="icon" aria-label={t('composer.options')} onClick={() => setSheet(true)} data-testid="composer-options-button" className="shrink-0 rounded-full">
                <SlidersHorizontal className="size-4" />
              </Button>
            ) : null}
            {attach ? (
              <>
                <Menu>
                  <MenuTrigger asChild>
                    <Button variant="ghost" size="icon" aria-label={t('composer.add')} title={t('composer.add')} data-testid="composer-plus" className="shrink-0 rounded-full">
                      <Plus className="size-5" />
                    </Button>
                  </MenuTrigger>
                  <MenuContent align="start" className="w-60">
                    <MenuItem icon={<Paperclip className="mt-0.5 size-4" />} disabled={!!attach.disabledReason} hint={attach.disabledReason} onSelect={() => fileRef.current?.click()} testId="composer-attach">
                      {t('composer.addFiles')}
                    </MenuItem>
                  </MenuContent>
                </Menu>
                <input
                  ref={fileRef}
                  type="file"
                  multiple
                  // 节点收任意文件时不限类型；只收图片（旧 daemon）时列出 agent 收的格式，再加上 image/*（HEIC 等会被转换）
                  accept={attach.files ? undefined : [...attach.accept, 'image/*'].join(',')}
                  className="hidden"
                  tabIndex={-1}
                  aria-hidden
                  disabled={!!attach.disabledReason}
                  data-testid="composer-file-input"
                  onChange={(e) => {
                    handleFiles(Array.from(e.target.files ?? []))
                    e.target.value = '' // 同一个文件可以再选一次
                  }}
                />
              </>
            ) : null}
            <textarea
              ref={ref}
              data-testid="composer-input"
              rows={1}
              value={text}
              onChange={(e) => setText(draftKey, e.target.value)}
              onKeyDown={onKeyDown}
              onPaste={onPaste}
              placeholder={placeholder ?? t('composer.placeholder')}
              aria-label={t('composer.label')}
              enterKeyHint={enterSends ? 'send' : 'enter'}
              className={cn(
                'max-h-[60dvh] min-h-9 min-w-0 flex-1 resize-none bg-transparent px-1.5 py-1.5 text-[0.9375rem] leading-6 placeholder:text-fg-subtle',
                // 焦点环画在整个框上（框的 focus-within）；强制颜色模式下没有 box-shadow，由 outline-hidden 留下的透明描边被系统画出来
                'focus:outline-hidden',
                // iOS Safari 聚焦字号小于 16px 的输入框会放大页面且不缩回：触屏上至少 16px
                '[@media(pointer:coarse)]:text-[max(0.9375rem,16px)]',
                // 按内容增高（最多 10 行，和上面脚本的上限一样）；空着时按 rows=1，不按占位文字的行数撑高
                'supports-[field-sizing:content]:max-h-[min(60dvh,calc(10lh+16px))] supports-[field-sizing:content]:not-placeholder-shown:field-sizing-content',
              )}
            />
            {running && onStop ? (
              // 危险色底上的图标用 danger-fg（深色主题里白色对比度不够）；Button 的 danger 变体自带 text-white，这里要压过它
              // 「再按一次 Esc 确认」时描边换成危险色（盖住焦点环的强调色）；强制颜色模式下颜色被系统统一，改用双线描边区分
              <Button ref={stopRef} variant="danger" size="icon" aria-label={t('composer.stop')} title={stopArmed ? t('composer.stopConfirm') : t('composer.stop')} onClick={onStop} onKeyDown={(e) => e.key === 'Escape' && !e.repeat && onEscape()} data-testid="composer-stop" data-armed={stopArmed} className={cn('shrink-0 rounded-full', stopArmed && 'outline-2 outline-offset-2 outline-danger forced-colors:outline-4 forced-colors:outline-double')}>
                <Square className="size-4 fill-current" />
              </Button>
            ) : null}
            <Button variant="primary" size="icon" aria-label={sendLabel} title={blockedReason ?? attachBlock ?? sendLabel} onClick={submit} disabled={!canSend} loading={sending} data-testid="composer-send" className="shrink-0 rounded-full">
              <ArrowUp className="size-4" />
            </Button>
          </div>
        </div>
        {wide && options ? <div className="mt-1.5">{options('inline', optionsCtl)}</div> : null}
        {!wide && options ? (
          <Sheet open={sheet} onOpenChange={setSheet} title={t('composer.options')} closeLabel={t('common.close')} testId="options-sheet">
            {options('stacked', optionsCtl)}
          </Sheet>
        ) : null}
      </div>
    </div>
  )
}
