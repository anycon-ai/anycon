import { useCallback, useEffect, useLayoutEffect, useRef, useState, type AnimationEvent, type ClipboardEvent, type DragEvent, type FocusEvent, type KeyboardEvent, type ReactNode } from 'react'
import { flushSync } from 'react-dom'
import { ArrowUp, Paperclip, Plus, SlidersHorizontal, Square } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AttachmentRef, NodeAttachmentLimits } from '@/protocol'
import { addFiles, clearItems, hydrateFromDraft, removeItem, retryItem, type AttachContext, type AttachNotice } from '@/features/attachments/composerUploads'
import { describeAttachNotice } from '@/features/attachments/errors'
import { acceptsAttachment } from '@/features/attachments/support'
import { ComposerAttachments } from '@/features/attachments/ui/ComposerAttachments'
import { supportsFieldSizing } from '@/lib/fieldSizing'
import { isImeKey } from '@/lib/ime'
import { useIsTouch, useIsWide, useMediaQuery } from '@/lib/useMediaQuery'
import { useDrafts, type AttachmentItem } from '@/stores/drafts'
import { usePrefs } from '@/stores/prefs'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { Sheet } from '@/ui/Overlay'
import { PlusMark } from './Logo'
import { ComposerSlotsContext, type ComposerSlots } from './composerSlots'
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
  /** 宽屏工具栏左组里、紧跟「＋」的上下文（新建会话的项目 / 工作位置）。窄屏不显示，调用方把它们放进 `options('stacked')`。 */
  context?: ReactNode
  /** 宽屏输入框上方靠右的一小块（会话页的分支 chip）。窄屏不显示，调用方把它放进 `options('stacked')`。 */
  aside?: ReactNode
  /**
   * 选项栏（SettingsControls）。宽屏是卡片里文字下面那一行工具栏，窄屏收进「⚙」底部弹层（堆叠布局）。
   * 宽屏时「＋」/ 上下文和停止 / 发送由 SettingsControls 从 composerSlots 取来排进它的两组，所以内联布局要渲染 SettingsControls；
   * 返回 null 时（选项还没准备好）输入框自己排这两头。
   */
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
  /**
   * 手机会话页（ADR-81）：草稿为空时收成右下角的「＋」浮动按钮，点了展开。收起时组件绝对定位在底部，
   * 不占布局高度，调用方的容器要是 `relative`，消息列表底部要留出按钮的高度（见 `onCollapsedChange`）。
   */
  collapsible?: boolean
  /** 收起 / 展开时回调（收起：只剩浮动按钮，不占布局高度）。 */
  onCollapsedChange?: (collapsed: boolean) => void
  /** 输入框上方的一行（会话页的后台任务 chip、「完成后提醒」条）。收起时放在浮动按钮左边。 */
  above?: ReactNode
  /**
   * 输入区下面还有东西（手机会话页的待审批横幅）：底部的安全区留给它，这里只留 24px。
   * 收起时组件绝对定位在容器底部，调用方把它和下面那条放在同一个容器里、它在前，浮动按钮就落在那条的上沿之上。
   */
  belowStrip?: boolean
}

/** 可收起的输入框所处的阶段：`opening` / `closing` 是展开 / 收回的动画在播。 */
type Phase = 'closed' | 'opening' | 'open' | 'closing'

/** 展开 / 收回动画的时长（和 index.css 里 `composer-grow` / `composer-shrink` 一致），再多留一点作 animationend 没来时的兜底。 */
const MORPH_FALLBACK_MS = 400
/** 这么久之内有过按下（点、触摸），失焦就不按「键盘收起」处理：点在外面由 pointerdown 处理，点在里面不收。 */
const POINTER_BLUR_MS = 800

const MAX_ROWS = 10
const NO_ITEMS: AttachmentItem[] = []

/**
 * 输入区：一张卡片。宽屏上面是缩略图和文字，下面一行工具栏（左：「＋」、上下文、权限、更多；右：agent、模型 · 思考、停止 / 发送）；
 * 窄屏一行（选项、「＋」、文字、停止 / 发送），选项在底部弹层里。卡片上方可以放提示和右侧一小块（分支 chip）。
 * 自动增高（最多 10 行）、Enter 规则、草稿持久化、运行中排队、停止。
 */
export function Composer({ draftKey, onSend, attachments: attach, onStop, running, blockedReason, context, aside, options, notice, queueNotice, placeholder, autoFocus, focusToken, sending, collapsible = false, onCollapsedChange, above, belowStrip = false }: ComposerProps) {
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
  const rootRef = useRef<HTMLDivElement>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  const reducedMotion = useMediaQuery('(prefers-reduced-motion: reduce)', false)
  // 可收起时，草稿为空的会话打开时是收起的；草稿从 IndexedDB 读出来有东西时由下面的 effect 展开
  const [phase, setPhase] = useState<Phase>(() => (collapsible && !(text.trim() || draftAttachments?.length) ? 'closed' : 'open'))
  const collapsed = collapsible && phase === 'closed'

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

  // 要聚焦（autoFocus、focusToken 变了）时，收起的输入框先展开，等它显示出来再聚焦。
  // 可收起时不理 autoFocus：进入会话页是收起的，不替用户弹键盘
  const wantFocus = useRef(false)
  useEffect(() => {
    if (!(autoFocus && !collapsible) && !focusToken) return
    wantFocus.current = true
    if (collapsible) setPhase((p) => (p === 'closed' || p === 'closing' ? 'open' : p))
  }, [autoFocus, focusToken, collapsible])
  useEffect(() => {
    if (!wantFocus.current || collapsed) return
    wantFocus.current = false
    ref.current?.focus()
  })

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

  // ---- 手机上收成浮动按钮（ADR-81）----
  const empty = !text.trim() && list.length === 0 && !draftAttachments?.length
  const collapse = useCallback((): void => setPhase((p) => (p === 'open' || p === 'opening' ? (reducedMotion ? 'closed' : 'closing') : p)), [reducedMotion])
  // 草稿里有东西就展开，不把写了一半的东西藏起来（读出草稿、回填未发送的消息时）；不聚焦
  useEffect(() => {
    if (collapsible && !empty) setPhase((p) => (p === 'closed' || p === 'closing' ? 'open' : p))
  }, [collapsible, empty])
  useEffect(() => {
    onCollapsedChange?.(collapsed)
  }, [collapsed, onCollapsedChange])
  // 动画播完进入终态；animationend 没来（元素被藏起来、动画被系统关掉）时由定时器兜底
  useEffect(() => {
    if (phase !== 'opening' && phase !== 'closing') return
    const id = setTimeout(() => setPhase(phase === 'opening' ? 'open' : 'closed'), MORPH_FALLBACK_MS)
    return () => clearTimeout(id)
  }, [phase])
  const onMorphEnd = (e: AnimationEvent<HTMLDivElement>): void => {
    if (e.target !== e.currentTarget) return
    setPhase((p) => (p === 'opening' ? 'open' : p === 'closing' ? 'closed' : p))
  }
  // 草稿为空、没有菜单或弹层开着时才收
  const idle = collapsible && (phase === 'open' || phase === 'opening') && empty && !menuOpen && !sheet
  const idleRef = useRef(idle)
  useLayoutEffect(() => {
    idleRef.current = idle
  })
  const lastPointer = useRef(0)
  // 点在输入区外面（消息、顶栏）就收；弹出的菜单、对话框、弹层在 portal 里，不算外面
  useEffect(() => {
    if (!collapsible) return
    const onDown = (e: PointerEvent): void => {
      lastPointer.current = performance.now()
      const target = e.target
      if (!(target instanceof Element) || rootRef.current?.contains(target)) return
      if (target.closest('[role="menu"], [role="dialog"], [role="alertdialog"], [data-radix-popper-content-wrapper]')) return
      if (idleRef.current) collapse()
    }
    document.addEventListener('pointerdown', onDown, true)
    return () => document.removeEventListener('pointerdown', onDown, true)
  }, [collapsible, collapse])
  // 不是点出来的失焦（iOS 键盘上的「完成」、Tab 出去）：焦点确实离开了输入区才收。
  // 切到别的应用时 activeElement 不变，不会收
  const onBlur = (e: FocusEvent<HTMLDivElement>): void => {
    if (!collapsible) return
    if (e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget)) return
    if (performance.now() - lastPointer.current < POINTER_BLUR_MS) return
    setTimeout(() => {
      if (rootRef.current?.contains(document.activeElement)) return
      if (idleRef.current) collapse()
    }, 0)
  }
  // 展开要在这次点击里同步聚焦：iOS Safari 只有这样才弹键盘。flushSync 先把输入框显示出来
  const expand = (): void => {
    flushSync(() => setPhase(reducedMotion ? 'open' : 'opening'))
    ref.current?.focus()
  }

  const submit = (): void => {
    if (!canSend) return
    const value = text.trim()
    setText(draftKey, '')
    if (attach) clearItems(draftKey)
    void onSend(value, readyRefs)
    // 发出去之后收回按钮、收起键盘，让出屏幕看回复
    if (collapsible) {
      ref.current?.blur()
      setPhase(reducedMotion ? 'closed' : 'closing')
    }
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

  // ---- 停止 / 发送共用右下角那个位置（web/DESIGN.md「输入框」）----
  // 空闲：发送。运行中、没写东西：停止占这个位置，发送不显示。运行中、写了东西（或有附件）：发送（排队 / 插话）占这个位置，
  // 停止退到它左边，变成不抢眼的幽灵按钮。停止始终是同一个元素、排在发送前面，换样子时焦点不丢
  const hasInput = text.trim().length > 0 || list.length > 0
  const showStop = !!(running && onStop)
  const stopInSlot = showStop && !hasInput
  const showSend = !stopInSlot
  const sendRef = useRef<HTMLButtonElement>(null)
  // 焦点在哪个按钮上：它消失或被禁用时（停止在本轮结束后消失、发送在发出后隐藏 / 禁用），把焦点交给发送或输入框，
  // 都不在就交给输入框，不让焦点掉到 <body>
  const slotFocus = useRef<'stop' | 'send' | null>(null)
  const onSlotFocus = (which: 'stop' | 'send') => (): void => {
    slotFocus.current = which
  }
  const onSlotBlur = (e: FocusEvent<HTMLButtonElement>): void => {
    const el = e.currentTarget
    if (e.relatedTarget) {
      slotFocus.current = null
      return
    }
    // 没有下一个焦点：可能是按钮正被移除（交给下面的 layout effect），也可能是点了空白处（按钮还在、还能用，就是真的失焦）
    setTimeout(() => {
      if (el.isConnected && !el.disabled && document.activeElement !== el) slotFocus.current = null
    }, 0)
  }
  useLayoutEffect(() => {
    const was = slotFocus.current
    if (!was) return
    const el = was === 'stop' ? stopRef.current : sendRef.current
    if (el && !el.disabled && document.activeElement === el) return
    const active = document.activeElement
    // 焦点已经被别的元素接走（不是掉到 <body>），不抢
    if (active && active !== document.body && active !== el) {
      slotFocus.current = null
      return
    }
    slotFocus.current = null
    // 手机上发出去之后输入框要收起、收键盘（submit 里 blur 了），不再把焦点放回输入框
    if (collapsible && phase !== 'open') return
    // 停止消失（本轮结束）→ 发送（能用的话）；发送消失（发出去了，运行中停止占回这个位置）→ 输入框，
    // 不交给停止：不然键盘用户紧接着再按一下 Enter 就把刚开始的这一轮停掉了
    const send = sendRef.current
    if (was === 'stop' && send && !send.disabled) send.focus()
    else if (!collapsible) ref.current?.focus()
  })
  const showQueueNotice = queueNotice && running && (text.trim() || readyRefs.length > 0)
  const queued = (className: string) =>
    showQueueNotice ? (
      <p className={cn('min-w-0 text-xs text-info', className)} data-testid="composer-queue-notice">
        {t('composer.queueNotice')}
      </p>
    ) : null

  const aboveRow = above ? (
    <div className="chat-column flex flex-wrap items-center gap-x-3 gap-y-1 pt-2" data-testid="composer-above">
      {above}
    </div>
  ) : null
  // 浮动按钮和展开后的卡片离底下 24px；底下直接是屏幕边时再加安全区，底下还有横幅时安全区归横幅
  const bottomPad = belowStrip ? 'pb-6' : 'pb-[calc(1.5rem+env(safe-area-inset-bottom))]'
  const morph = phase === 'opening' ? 'composer-grow' : phase === 'closing' ? 'composer-shrink' : undefined

  // 「＋」菜单：宽屏是工具栏最左边的一个小按钮（和选项按钮一样高），窄屏是那一行里的圆形图标按钮
  const plusMenu = attach ? (
    <>
      <Menu onOpenChange={setMenuOpen}>
        <MenuTrigger asChild>
          <Button variant="ghost" size={wide ? 'icon-sm' : 'icon'} aria-label={t('composer.add')} title={t('composer.add')} data-testid="composer-plus" className={wide ? 'shrink-0' : 'shrink-0 rounded-full'}>
            <Plus className={wide ? 'size-4' : 'size-5'} />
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
  ) : null

  const placeholderText = placeholder ?? t('composer.placeholder')
  // 字号随指针类型变：iOS Safari 聚焦字号小于 16px 的输入框会放大页面且不缩回，触屏上至少 16px。占位文字跟着用同一个字号
  const inputFont = 'text-[0.9375rem] leading-6 [@media(pointer:coarse)]:text-[max(0.9375rem,16px)]'
  const inputPad = wide ? 'px-3 pb-1.5 pt-2.5' : 'px-1.5 py-1.5'
  const input = (
    // 占位文字自己画（下面的 span）：浏览器的占位文字在 textarea 里会折行，一行高的框底下露出第二行的上半截；
    // Chromium 不对 textarea 的 ::placeholder 做 text-overflow，nowrap 之后最后一个字被切掉半个。
    // 原生的 placeholder 属性留着（读屏读它，:placeholder-shown 决定空着时按一行算高度），只是字透明、不折行
    <div className={cn('relative', !wide && 'min-w-0 flex-1')}>
      <textarea
        ref={ref}
        data-testid="composer-input"
        rows={1}
        value={text}
        onChange={(e) => setText(draftKey, e.target.value)}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        placeholder={placeholderText}
        aria-label={t('composer.label')}
        enterKeyHint={enterSends ? 'send' : 'enter'}
        className={cn(
          'block max-h-[60dvh] min-h-9 w-full resize-none bg-transparent placeholder:whitespace-nowrap placeholder:text-transparent',
          inputFont,
          // 宽屏占满卡片的宽度、工具栏在下面；窄屏夹在一行按钮中间。上下内边距加起来都是 16px 以内，和增高上限里的 16px 对应
          inputPad,
          // 聚焦样式画在整张卡片上（卡片的 focus-within）；强制颜色模式下没有卡片边框的颜色变化，由 outline-hidden 留下的透明描边被系统画出来
          'focus:outline-hidden',
          // 强制颜色模式下系统会改掉透明的字色：那时用原生的占位文字（不折行），不画下面的 span，免得叠成两份
          'forced-colors:placeholder:text-[GrayText]',
          // 按内容增高（最多 10 行，和上面脚本的上限一样）；空着时按 rows=1，不按占位文字的行数撑高
          'supports-[field-sizing:content]:max-h-[min(60dvh,calc(10lh+16px))] supports-[field-sizing:content]:not-placeholder-shown:field-sizing-content',
        )}
      />
      {text.length === 0 ? (
        // 只占一行，放不下截断成「…」
        <span className={cn('pointer-events-none absolute inset-x-0 top-0 truncate text-fg-subtle forced-colors:hidden', inputFont, inputPad)} aria-hidden data-testid="composer-placeholder">
          {placeholderText}
        </span>
      ) : null}
    </div>
  )

  // 停止 / 发送：同样大小的圆（细指针 32px、粗指针 40px）。停止不用危险色：它是运行中最常按的按钮，红色实心圆会一直盯着人看，
  // 而且停止不会丢东西（已经产生的输出都在）；用中性的实心圆（前景色作底、反色图标）。
  // 「再按一次 Esc 确认」时加危险色描边（盖住焦点环的强调色）；强制颜色模式下颜色被系统统一，改用双线描边区分
  const slotButtons = (
    <>
      {showStop ? (
        <Button
          ref={stopRef}
          variant="ghost"
          size="icon"
          aria-label={t('composer.stop')}
          title={stopArmed ? t('composer.stopConfirm') : t('composer.stop')}
          onClick={onStop}
          onKeyDown={(e) => e.key === 'Escape' && !e.repeat && onEscape()}
          onFocus={onSlotFocus('stop')}
          onBlur={onSlotBlur}
          data-testid="composer-stop"
          data-armed={stopArmed}
          data-slot={stopInSlot ? 'main' : 'aside'}
          className={cn(
            'size-8 shrink-0 rounded-full pointer-coarse:size-10',
            stopInSlot && 'bg-fg text-bg hover:bg-fg/85 hover:text-bg active:bg-fg/75 active:text-bg forced-colors:border forced-colors:border-[ButtonText]',
            stopArmed && 'outline-2 outline-offset-2 outline-danger forced-colors:outline-4 forced-colors:outline-double',
          )}
        >
          <Square className="size-3.5 fill-current" />
        </Button>
      ) : null}
      {showSend ? (
        <Button ref={sendRef} variant="primary" size="icon" aria-label={sendLabel} title={blockedReason ?? attachBlock ?? sendLabel} onClick={submit} disabled={!canSend} loading={sending} onFocus={onSlotFocus('send')} onBlur={onSlotBlur} data-testid="composer-send" className="size-8 shrink-0 rounded-full pointer-coarse:size-10">
          <ArrowUp className="size-4" />
        </Button>
      ) : null}
    </>
  )

  // 宽屏工具栏的两头：左边「＋」和上下文（新建会话的项目 / 工作位置），右边停止 / 发送。
  // 有选项时由 SettingsControls 把它们排进自己的两组（composerSlots）；没有选项时这里自己排
  const slots: ComposerSlots = {
    start:
      plusMenu || context ? (
        <>
          {plusMenu}
          {context ? (
            <div className="flex items-center gap-1" data-testid="composer-context">
              {context}
            </div>
          ) : null}
        </>
      ) : null,
    end: slotButtons,
  }
  const inlineOptions = wide && options ? options('inline', optionsCtl) : null

  return (
    <div
      ref={rootRef}
      className={collapsed ? 'pointer-events-none absolute inset-x-0 bottom-0 z-10' : 'shrink-0 bg-bg'}
      data-testid="composer"
      data-collapsed={collapsible ? collapsed : undefined}
      onBlur={onBlur}
    >
      {collapsed ? (
        // 收起：右下角的 A+ 按钮，和展开后输入框的右下角在同一个位置；上方那一行放在它左边
        <div className={cn('chat-column flex items-end justify-end gap-3', bottomPad)}>
          {above ? (
            <div className="pointer-events-auto mr-auto flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 rounded-2xl bg-bg/95 px-2 py-1.5 shadow-pop" data-testid="composer-above">
              {above}
            </div>
          ) : null}
          <button
            type="button"
            onClick={expand}
            aria-label={t('composer.open')}
            title={t('composer.open')}
            aria-expanded={false}
            data-testid="composer-fab"
            className="pointer-events-auto flex size-14 shrink-0 items-center justify-center rounded-full bg-accent text-accent-fg shadow-pop transition-colors hover:bg-accent-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent active:bg-accent-hover"
          >
            <PlusMark className="size-10" />
          </button>
        </div>
      ) : (
        aboveRow
      )}
      <div
        className={cn('chat-column relative pt-2', bottomPad, collapsed && 'hidden')}
        data-testid="composer-dropzone"
        data-dragging={dragging}
        onDragEnter={onDragEnter}
        onDragOver={onDragOver}
        onDragLeave={onDragLeave}
        onDrop={onDrop}
      >
        {notice}
        {blockedReason ? (
          <p className="mb-1 text-xs text-warning" data-testid="composer-blocked">
            {blockedReason}
          </p>
        ) : null}
        {wide && aside ? (
          // 排队提示靠左、分支 chip 靠右，放在同一行；左右和输入框卡片的边对齐
          <div className="mb-1 flex min-w-0 items-center justify-between gap-3">
            {queued('')}
            <div className="ml-auto flex min-w-0 items-center justify-end gap-2" data-testid="composer-aside">
              {aside}
            </div>
          </div>
        ) : (
          queued('mb-1')
        )}
        {/* 一张卡片：宽屏上面是文字、下面一行工具栏；窄屏一行（选项、＋、文字、停止 / 发送）。
            聚焦时只把 1px 边框换成强调色（对底色 ≥ 3:1），不再加外环：工具栏里的按钮有自己的焦点环，卡片再套一圈就成了两层。
            不设 overflow-hidden：里面按钮的焦点环会伸出卡片边缘 */}
        <div className={cn('relative rounded-xl border border-border-strong bg-surface shadow-sm transition-colors focus-within:border-accent', morph)} onAnimationEnd={onMorphEnd} data-testid="composer-box">
          {morph ? (
            // 展开时淡出、收回时淡入的 A+，和浮动按钮里的那个同一个位置、同一个大小
            <span className="composer-morph-plus pointer-events-none absolute bottom-0 right-0 flex size-14 items-center justify-center text-accent-fg" aria-hidden>
              <PlusMark className="size-10" />
            </span>
          ) : null}
          {dragging ? (
            // 盖住整张卡片（连同边框），圆角跟着卡片
            <div className="pointer-events-none absolute -inset-px z-10 flex items-center justify-center rounded-[inherit] border-2 border-dashed border-accent bg-accent-subtle/90 text-sm font-medium text-accent-text" data-testid="composer-drop-hint">
              {attach?.disabledReason ?? (attach?.files ? t('composer.dropHintFiles') : t('composer.dropHint'))}
            </div>
          ) : null}
          {attach && list.length > 0 ? <ComposerAttachments nodeId={attach.nodeId} items={list} unsupported={unsupported} onRemove={(id) => removeItem(draftKey, attach.nodeId, id)} onRetry={(id) => retryItem(draftKey, id)} /> : null}
          {wide ? (
            <>
              {input}
              <div className="px-1.5 pb-1.5" data-testid="composer-toolbar">
                {inlineOptions ? (
                  <ComposerSlotsContext.Provider value={slots}>{inlineOptions}</ComposerSlotsContext.Provider>
                ) : (
                  <div className="flex flex-wrap items-center gap-1">
                    <div className="flex grow basis-0 items-center gap-1">{slots.start}</div>
                    <div className="ml-auto flex max-w-full items-center justify-end gap-1">{slots.end}</div>
                  </div>
                )}
              </div>
            </>
          ) : (
            <div className="flex items-end gap-1 p-2">
              {options ? (
                <Button variant="ghost" size="icon" aria-label={t('composer.options')} onClick={() => setSheet(true)} data-testid="composer-options-button" className="shrink-0 rounded-full">
                  <SlidersHorizontal className="size-4" />
                </Button>
              ) : null}
              {plusMenu}
              {input}
              {slotButtons}
            </div>
          )}
        </div>
        {!wide && options ? (
          <Sheet open={sheet} onOpenChange={setSheet} title={t('composer.options')} closeLabel={t('common.close')} testId="options-sheet">
            {options('stacked', optionsCtl)}
          </Sheet>
        ) : null}
      </div>
    </div>
  )
}
