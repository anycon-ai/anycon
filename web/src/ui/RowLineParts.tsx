// 紧凑的列表元数据：窄屏只在段之间换行，最多两行；比整行还宽的段才从中间截断。
import { Fragment } from 'react'
import { cn } from '@/ui/cn'

/** 这一份只用于显示；调用方另给读屏提供完整文字。 */
export function RowLineParts({ parts }: { parts: readonly string[] }) {
  return (
    <span aria-hidden className="block truncate max-md:max-h-[2lh] max-md:whitespace-normal max-md:[--row-line-separator:0.86em]">
      {/* 每段带着分隔点一起换行；向左移一个分隔点的宽度，让裁剪框遮住每行开头的点。 */}
      <span className="max-md:-ml-(--row-line-separator) max-md:block">
        {parts.map((part, index) => (
          <Fragment key={index}>
            {index > 0 ? <wbr className="md:hidden" /> : null}
            <span className="max-md:inline-block max-md:max-w-full max-md:overflow-hidden max-md:text-ellipsis max-md:whitespace-pre max-md:align-top">
              <span data-row-line-separator className={cn('max-md:inline-block max-md:w-(--row-line-separator) max-md:text-center', index === 0 && 'md:hidden')}>{' · '}</span>
              <span data-row-line-part>{part}</span>
            </span>
          </Fragment>
        ))}
      </span>
    </span>
  )
}
