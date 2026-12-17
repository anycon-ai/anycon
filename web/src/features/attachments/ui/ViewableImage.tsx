// 点了能看大图的图片：把一张已经显示出来的图包成按钮，点开是和附件同一个看大图的对话框（docs/spec/web.md § 4.6「附件」）。
// 读文件的图片、Markdown 里的图用它；附件的缩略图自己处理（还有加载中、失败的状态）。
import { useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import { ImageViewer, type ViewerImage } from './ImageViewer'

export function ViewableImage({ image, className, children, testId }: { image: ViewerImage; className?: string; children: ReactNode; testId?: string }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <>
      <button type="button" onClick={() => setOpen(true)} aria-label={t('attachment.open', { name: image.name })} className={cn('max-w-full cursor-zoom-in rounded-md', className)} data-testid={testId}>
        {children}
      </button>
      <ImageViewer open={open} onOpenChange={setOpen} image={image} />
    </>
  )
}
