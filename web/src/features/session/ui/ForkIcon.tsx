// 会话分叉的图标：lucide 的 Split 顺时针转 90°，主干在左、两支分向右上和右下，与 Claude 的分叉图标同形。
import { Split } from 'lucide-react'
import { cn } from '@/ui/cn'

export function ForkIcon({ className }: { className?: string }) {
  return <Split className={cn('rotate-90', className)} aria-hidden />
}
