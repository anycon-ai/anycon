import { ShieldQuestion } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'

/**
 * 手机上的待审批横幅（spec/web.md § 3.3）：固定在底部，不遮消息（会话页在输入区下面，见 SessionPage）。点「查看」跳到那条请求（卡片里才有完整内容和按钮，
 * 横幅本身不提供一键允许——看不到内容就批准是最危险的做法）。≥768px 用不到：右栏 / 左栏已经常驻显示待审批。
 */
export function ApprovalBanner({ count, title, onReview, reviewLabel, className }: { count: number; title: string; onReview: () => void; reviewLabel?: string; className?: string }) {
  const { t } = useTranslation()
  return (
    // 中性底、正文色字，只有图标和上边框是琥珀色：整条染色会和下面的输入框抢视线
    <div role="status" className={cn('flex items-center gap-2 border-t border-warning/40 bg-bg-subtle px-3 py-2 text-sm text-fg md:hidden', className)} data-testid="approval-banner">
      <ShieldQuestion className="size-4 shrink-0 text-warning" aria-hidden />
      <span className="min-w-0 flex-1 truncate">{count > 1 ? t('approval.many', { count }) : t('approval.one', { title })}</span>
      <Button size="sm" variant="outline" onClick={onReview} data-testid="approval-banner-review">
        {reviewLabel ?? t('approval.review')}
      </Button>
    </div>
  )
}
