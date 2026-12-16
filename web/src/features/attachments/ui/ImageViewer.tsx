// 看大图的对话框（Radix Dialog：焦点困住、Esc 关闭；手机上向下滑也关闭）：文件名、尺寸 / 大小、下载。消息里的图和输入框里还没发送的图共用。
import { useEffect, useRef, useState, type PointerEvent } from 'react'
import { Dialog as RDialog } from 'radix-ui'
import { Download, X } from 'lucide-react'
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
function useSwipeToDismiss(open: boolean, close: () => void) {
  const [offset, setOffset] = useState(0)
  const [zoomed, setZoomed] = useState(false)
  const start = useRef<{ x: number; y: number; t: number; id: number } | null>(null)
  const touches = useRef(new Set<number>())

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
    if (e.pointerType !== 'touch') return
    touches.current.add(e.pointerId)
    if (touches.current.size > 1 || pageZoomed()) {
      reset()
      return
    }
    start.current = { x: e.clientX, y: e.clientY, t: e.timeStamp, id: e.pointerId }
  }
  const move = (e: PointerEvent): void => {
    const s = start.current
    if (!s || s.id !== e.pointerId) return
    setOffset(dismissOffset(e.clientX - s.x, e.clientY - s.y))
  }
  const up = (e: PointerEvent): void => {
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
    touches.current.delete(e.pointerId)
    reset()
  }

  return {
    offset,
    handlers: { onPointerDown: down, onPointerMove: move, onPointerUp: up, onPointerCancel: cancel },
    // 不放大时把单指拖动留给我们（双指缩放照常）；放大了就全交给浏览器
    touchAction: zoomed ? 'auto' : 'pinch-zoom',
  } as const
}

export function ImageViewer({ open, onOpenChange, image }: { open: boolean; onOpenChange: (v: boolean) => void; image: ViewerImage }) {
  const { t } = useTranslation()
  const swipe = useSwipeToDismiss(open, () => onOpenChange(false))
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
                {describeImage(image)}
              </RDialog.Description>
            </div>
            <a href={image.url} download={nameForMime(image.name, image.mime)} data-testid="attachment-download" className="inline-flex h-control-sm shrink-0 items-center gap-1.5 rounded-md border border-border-strong px-3 text-control-sm font-medium text-fg hover:bg-bg-hover">
              <Download className="size-4" aria-hidden />
              {t('attachment.download')}
            </a>
          </div>
          {/* 这一层是滚动容器，浏览器按它自己的 touch-action 决定要不要接管拖动：不在这里也写一遍，从图上开始的下滑会被当成原生平移 */}
          <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto rounded-md bg-bg-muted p-1" style={{ touchAction: swipe.touchAction }}>
            <img src={image.url} alt={image.name} className="max-h-[75dvh] max-w-full object-contain" data-testid="attachment-viewer-image" />
          </div>
          <RDialog.Close aria-label={t('common.close')} className="absolute right-3 top-3 rounded-md p-1.5 text-fg-subtle hover:bg-bg-hover hover:text-fg">
            <X className="size-4" />
          </RDialog.Close>
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  )
}
