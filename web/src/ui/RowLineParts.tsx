// 紧凑的列表元数据：窄屏只在段之间换行，最多两行；比整行还宽的段才从中间截断。
import { Fragment } from 'react'

/** 这一份只用于显示；调用方另给读屏提供完整文字。 */
export function RowLineParts({ parts }: { parts: readonly string[] }) {
  return (
    <span aria-hidden className="block truncate max-md:max-h-[2lh] max-md:whitespace-normal">
      {parts.map((part, index) => (
        <Fragment key={index}>
          {index > 0 ? <wbr className="md:hidden" /> : null}
          <span className="max-md:inline-block max-md:max-w-full max-md:overflow-hidden max-md:text-ellipsis max-md:whitespace-pre max-md:align-top">
            {index > 0 ? ' · ' : ''}{part}
          </span>
        </Fragment>
      ))}
    </span>
  )
}
