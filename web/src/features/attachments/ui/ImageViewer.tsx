// 看大图的对话框（Radix Dialog：焦点困住、Esc 关闭；手机上向下滑也关闭）：文件名、尺寸 / 大小、下载，点图在「适应窗口」和「原始大小」之间切换。
// 消息里的附件、输入框里还没发送的图、读文件的图片和 Markdown 里的图共用（docs/spec/web.md § 4.6「附件」）。
import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent } from 'react'
import { Dialog as RDialog } from 'radix-ui'
import { Download, X, ZoomIn, ZoomOut } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { formatBytes } from '@/lib/format'
import { nameForMime } from '../normalize'
import { dismissOffset, dismissOverlayOpacity, dismissVerdict } from '../swipe'

export interface ViewerImage {
  url: string
  name: string
  mime: string
  width?: number | null
  height?: number | null
  /** 规整前（还没算出来）可能没有。 */
  bytes?: number
}

/** 拖动超过这么多像素就不算一次点击（点图切换缩放时用）。 */
const TAP_SLOP = 8

export function describeImage(img: Pick<ViewerImage, 'width' | 'height' | 'bytes'>): string {
  const dims = img.width && img.height ? `${img.width}×${img.height}` : null
  return [dims, img.bytes !== undefined ? formatBytes(img.bytes) : null].filter(Boolean).join(' · ')
}

/** 页面被双指放大了：这时单指拖动是在放大的页面里挪，不能当成「向下滑关闭」。 */
function pageZoomed(): boolean {
  return (window.visualViewport?.scale ?? 1) > 1.01
}

/**
 * 向下滑关闭：只认单指触摸，跟手往下移，松手时够远或够快就关，否则弹回去。
 * 第二根手指落下（双指缩放）就放弃这次滑动；页面已经放大时不接手势，`touch-action` 也放开，让浏览器照常平移。
 */
function useSwipeToDismiss(open: boolean, enabled: boolean, close: () => void) {
  const [offset, setOffset] = useState(0)
  const [zoomed, setZoomed] = useState(false)
  const start = useRef<{ x: number; y: number; t: number; id: number } | null>(null)
  const touches = useRef(new Set<number>())
  // 这次按下的位置和之后有没有移动过：拖过了，松手时浏览器补发的 click 不算点图
  const origin = useRef<{ x: number; y: number } | null>(null)
  const dragged = useRef(false)

  // 关的时候留着拖到的位置：退场动画从那里淡出。下次打开时在渲染里就归零（不等 effect），
  // 新打开的对话框不会先画在上次拖到的地方、再过渡回来
  const [wasOpen, setWasOpen] = useState(open)
  if (open !== wasOpen) {
    setWasOpen(open)
    if (open) setOffset(0)
  }

  useEffect(() => {
    // 对话框在手指还按着时被关掉（Esc、点遮罩）收不到抬起：每次开关都清掉，免得之后的单指滑动被当成双指
    touches.current.clear()
    start.current = null
    if (!open) return
    const vv = window.visualViewport
    const sync = (): void => setZoomed(pageZoomed())
    sync()
    vv?.addEventListener('resize', sync)
    return () => vv?.removeEventListener('resize', sync)
  }, [open])

  const reset = (): void => {
    start.current = null
    setOffset(0)
  }
  const down = (e: PointerEvent): void => {
    origin.current = { x: e.clientX, y: e.clientY }
    dragged.current = false
    if (e.pointerType !== 'touch') return
    touches.current.add(e.pointerId)
    if (touches.current.size > 1 || pageZoomed() || !enabled) {
      reset()
      return
    }
    start.current = { x: e.clientX, y: e.clientY, t: e.timeStamp, id: e.pointerId }
  }
  const move = (e: PointerEvent): void => {
    const o = origin.current
    if (o && Math.hypot(e.clientX - o.x, e.clientY - o.y) > TAP_SLOP) dragged.current = true
    const s = start.current
    if (!s || s.id !== e.pointerId) return
    setOffset(dismissOffset(e.clientX - s.x, e.clientY - s.y))
  }
  const up = (e: PointerEvent): void => {
    origin.current = null
    touches.current.delete(e.pointerId)
    const s = start.current
    if (!s || s.id !== e.pointerId) return
    const dismiss = dismissVerdict(e.clientX - s.x, e.clientY - s.y, e.timeStamp - s.t, e.pointerType)
    if (!dismiss) {
      reset()
      return
    }
    start.current = null
    close()
  }
  const cancel = (e: PointerEvent): void => {
    // 浏览器接管了这次触摸（平移、缩放）：之后不会有 click，也不算点图
    origin.current = null
    dragged.current = true
    touches.current.delete(e.pointerId)
    reset()
  }

  return {
    offset,
    handlers: { onPointerDown: down, onPointerMove: move, onPointerUp: up, onPointerCancel: cancel },
    // 不放大时把单指拖动留给我们（双指缩放照常）；页面放大了、图在原始大小时全交给浏览器平移
    touchAction: zoomed || !enabled ? 'auto' : 'pinch-zoom',
    /** 刚才那次按下之后拖动过（不是一次点击）。 */
    wasDrag: () => dragged.current,
  } as const
}

/**
 * 点图切换「适应窗口」和「原始大小」。原始大小时图可以在框里横竖滚动；切过去时把点的那个位置留在手指下面。
 * 图本来就没被缩小（原始尺寸放得下）时不提供切换。
 */
function useZoom(open: boolean) {
  const [zoomed, setZoomed] = useState(false)
  const [canZoom, setCanZoom] = useState(false)
  const imgRef = useRef<HTMLImageElement>(null)
  const boxRef = useRef<HTMLDivElement>(null)
  // 切到原始大小前点的位置：在图上的比例、在框里的偏移
  const anchor = useRef<{ fx: number; fy: number; ox: number; oy: number } | null>(null)

  const measure = (): void => {
    const img = imgRef.current
    if (!img || !img.naturalWidth) return
    setCanZoom(img.naturalWidth > img.clientWidth + 1 || img.naturalHeight > img.clientHeight + 1)
  }

  // 关的时候保持原样（退场动画里图不跳）；下次打开时在渲染里就回到适应窗口
  const [wasOpen, setWasOpen] = useState(open)
  if (open !== wasOpen) {
    setWasOpen(open)
    if (open) setZoomed(false)
  }

  useEffect(() => {
    if (!open) return
    window.addEventListener('resize', measure)
    return () => window.removeEventListener('resize', measure)
  }, [open])

  useLayoutEffect(() => {
    const a = anchor.current
    const img = imgRef.current
    const box = boxRef.current
    anchor.current = null
    if (!zoomed || !a || !img || !box) return
    box.scrollLeft = img.offsetLeft + a.fx * img.offsetWidth - a.ox
    box.scrollTop = img.offsetTop + a.fy * img.offsetHeight - a.oy
  }, [zoomed])

  const toggle = (e?: MouseEvent): void => {
    if (zoomed) {
      setZoomed(false)
      // 回到适应窗口后重新量一次（框的大小可能在原始大小时变过）
      requestAnimationFrame(measure)
      return
    }
    if (!canZoom) return
    const img = imgRef.current
    const box = boxRef.current
    if (e && img && box && e.detail > 0) {
      const r = img.getBoundingClientRect()
      const b = box.getBoundingClientRect()
      anchor.current = { fx: (e.clientX - r.left) / (r.width || 1), fy: (e.clientY - r.top) / (r.height || 1), ox: e.clientX - b.left, oy: e.clientY - b.top }
    }
    setZoomed(true)
  }

  return { zoomed, canZoom, toggle, measure, imgRef, boxRef } as const
}

export function ImageViewer({ open, onOpenChange, image }: { open: boolean; onOpenChange: (v: boolean) => void; image: ViewerImage }) {
  const { t } = useTranslation()
  const zoom = useZoom(open)
  const swipe = useSwipeToDismiss(open, !zoom.zoomed, () => onOpenChange(false))
  // 没给宽高（读文件的图片、Markdown 里的图）就用图片加载后的原始尺寸
  const [natural, setNatural] = useState<{ width: number; height: number } | null>(null)
  useEffect(() => setNatural(null), [image.url])
  const meta = describeImage({ width: image.width ?? natural?.width, height: image.height ?? natural?.height, bytes: image.bytes })
  // 跟手时不要过渡（会拖泥带水）；松手弹回去时才有，减弱动效时也没有
  const settle = swipe.offset === 0 ? 'motion-safe:transition-[transform,opacity] motion-safe:duration-(--dur-slow)' : ''
  return (
    <RDialog.Root open={open} onOpenChange={onOpenChange}>
      <RDialog.Portal>
        <RDialog.Overlay className={`anim-overlay fixed inset-0 z-40 bg-black/60 backdrop-blur-[1px] ${settle}`} style={{ opacity: dismissOverlayOpacity(swipe.offset) }} />
        <RDialog.Content
          data-testid="attachment-viewer"
          className={`anim-dialog anim-exit-fade fixed left-1/2 top-1/2 z-50 flex max-h-[92dvh] w-[calc(100vw-1.5rem)] max-w-4xl -translate-x-1/2 -translate-y-1/2 flex-col gap-3 rounded-lg border border-border bg-surface p-4 shadow-pop focus:outline-none ${settle}`}
          style={{ transform: swipe.offset ? `translateY(${swipe.offset}px)` : undefined, touchAction: swipe.touchAction }}
          {...swipe.handlers}
        >
          <div className="flex items-start gap-3 pr-8">
            <div className="min-w-0 flex-1">
              <RDialog.Title className="truncate text-sm font-semibold" title={image.name}>
                {image.name}
              </RDialog.Title>
              <RDialog.Description className="text-xs text-fg-muted" data-testid="attachment-viewer-meta">
                {meta}
              </RDialog.Description>
            </div>
            {zoom.canZoom || zoom.zoomed ? (
              <button
                type="button"
                onClick={() => zoom.toggle()}
                aria-pressed={zoom.zoomed}
                aria-label={t('attachment.actualSize')}
                title={t('attachment.actualSize')}
                data-testid="attachment-viewer-zoom"
                className="inline-flex size-control-sm shrink-0 items-center justify-center rounded-md border border-border-strong text-fg hover:bg-bg-hover"
              >
                {zoom.zoomed ? <ZoomOut className="size-4" aria-hidden /> : <ZoomIn className="size-4" aria-hidden />}
              </button>
            ) : null}
            <a href={image.url} download={nameForMime(image.name, image.mime)} data-testid="attachment-download" className="inline-flex h-control-sm shrink-0 items-center gap-1.5 rounded-md border border-border-strong px-3 text-control-sm font-medium text-fg hover:bg-bg-hover">
              <Download className="size-4" aria-hidden />
              {t('attachment.download')}
            </a>
          </div>
          {/* 这一层是滚动容器，浏览器按它自己的 touch-action 决定要不要接管拖动：不在这里也写一遍，从图上开始的下滑会被当成原生平移。
              图用 m-auto 居中而不是 justify-center：原始大小比框大时，居中会把左边、上边裁到滚不到的地方 */}
          <div ref={zoom.boxRef} className="scroll-thin flex min-h-0 flex-1 overflow-auto rounded-md bg-bg-muted p-1" style={{ touchAction: swipe.touchAction }} data-zoomed={zoom.zoomed || undefined}>
            {/* 点图切换缩放；键盘用上面的按钮 */}
            <img
              ref={zoom.imgRef}
              src={image.url}
              alt={image.name}
              className={zoom.zoomed ? 'm-auto max-w-none cursor-zoom-out' : `m-auto max-h-[75dvh] max-w-full object-contain ${zoom.canZoom ? 'cursor-zoom-in' : ''}`}
              data-testid="attachment-viewer-image"
              draggable={false}
              onLoad={(e) => {
                const img = e.currentTarget
                setNatural({ width: img.naturalWidth, height: img.naturalHeight })
                zoom.measure()
              }}
              onClick={(e) => {
                if (!swipe.wasDrag()) zoom.toggle(e)
              }}
            />
          </div>
          <RDialog.Close aria-label={t('common.close')} className="absolute right-3 top-3 rounded-md p-1.5 text-fg-subtle hover:bg-bg-hover hover:text-fg">
            <X className="size-4" />
          </RDialog.Close>
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  )
}
