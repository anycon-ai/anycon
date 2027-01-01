import { CircleAlert, CircleCheck, CirclePause, CircleX, Clock, CloudOff, LoaderCircle, Unplug, WifiOff } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import type { Tone } from '@/ui/Misc'
import type { SessionDisplayStatus } from '@/features/session/group'
import type { NodeConnState } from '@/transport/connection'

/** 左栏标题和其他列表的实心点共用呼吸条件，排队和等审批各有自己的图标。 */
export function isPulsingStatus(status: SessionDisplayStatus): boolean {
  return status === 'running' || status === 'starting' || status === 'background'
}

export function sessionTone(status: SessionDisplayStatus) {
  switch (status) {
    case 'running':
    case 'starting':
    case 'background':
      return 'accent' as const
    case 'waiting_permission':
      return 'warning' as const
    case 'error':
      return 'danger' as const
    case 'queued':
    case 'interrupted':
      return 'warning' as const
    default:
      return 'neutral' as const
  }
}

/** 状态图标的颜色（只给文字色：形状都画成 currentColor，放进 chip 时跟着 chip 的文字色走）。 */
const toneText: Record<Tone, string> = {
  neutral: 'text-fg-subtle',
  accent: 'text-accent',
  success: 'text-success',
  warning: 'text-warning',
  danger: 'text-danger',
  info: 'text-info',
}

/**
 * 会话状态的形状（DESIGN.md「状态不只靠颜色」）：运行中 / 启动中 / 后台运行是会呼吸的实心点，空闲是实心点，结束是空心圈，
 * 等审批是「!」、排队是钟、中断是暂停、出错是「×」——出错和未读小红点（实心红点）一眼分得开。
 * 画成 currentColor、对读屏隐藏，颜色和文字由调用方给（`SessionDot` / chip）。
 */
export function SessionStatusIcon({ status, className }: { status: SessionDisplayStatus; className?: string }) {
  const box = cn('inline-grid size-3 shrink-0 place-items-center', className)
  const icon = 'size-3 shrink-0'
  switch (status) {
    case 'waiting_permission':
      return <CircleAlert aria-hidden strokeWidth={2.5} className={cn(icon, className)} data-shape="alert" />
    case 'queued':
      return <Clock aria-hidden strokeWidth={2.5} className={cn(icon, className)} data-shape="clock" />
    case 'interrupted':
      return <CirclePause aria-hidden strokeWidth={2.5} className={cn(icon, className)} data-shape="pause" />
    case 'error':
      return <CircleX aria-hidden strokeWidth={2.5} className={cn(icon, className)} data-shape="x" />
    case 'ended':
      return (
        <span aria-hidden className={box} data-shape="ring">
          <span className="size-2 rounded-full border-[1.5px] border-current" />
        </span>
      )
    default:
      return (
        <span aria-hidden className={box} data-shape="dot">
          <span className={cn('size-2 rounded-full bg-current forced-colors:bg-[CanvasText]', isPulsingStatus(status) && 'animate-pulse-soft')} />
        </span>
      )
  }
}

/** 列表行上的会话状态标记：只是图形（对读屏隐藏），状态的文字由调用方另外给（chip、行上的说明或只给读屏的文字）。 */
export function SessionDot({ status }: { status: SessionDisplayStatus }) {
  return (
    <span className={cn('inline-flex shrink-0', toneText[sessionTone(status)])} data-status={status}>
      <SessionStatusIcon status={status} />
    </span>
  )
}

/** 节点连接状态的图标（顶栏的节点状态 chip；手机上 chip 只剩这个图标）：在线是对勾，连接中转圈，离线、断开、认不出各有各的形状。 */
export function ConnectionIcon({ conn, className }: { conn: NodeConnState; className?: string }) {
  const cls = cn('size-3 shrink-0', className)
  switch (conn) {
    case 'ready':
      return <CircleCheck aria-hidden strokeWidth={2.5} className={cls} />
    case 'peer_offline':
      return <CloudOff aria-hidden strokeWidth={2.5} className={cls} />
    case 'hub_disconnected':
      return <WifiOff aria-hidden strokeWidth={2.5} className={cls} />
    case 'noise_failed':
      return <Unplug aria-hidden strokeWidth={2.5} className={cls} />
    default:
      return <LoaderCircle aria-hidden strokeWidth={2.5} className={cn(cls, 'animate-spin')} />
  }
}

/** 未读小红点：会话停下来之后还有你没看过的输出（features/session/marks.ts 的 `isUnread`）。 */
export function UnreadDot({ className }: { className?: string }) {
  const { t } = useTranslation()
  return (
    <span role="img" aria-label={t('session.unread')} title={t('session.unread')} className={cn('inline-block size-2 shrink-0 rounded-full bg-danger', className)} data-testid="unread-dot" />
  )
}
