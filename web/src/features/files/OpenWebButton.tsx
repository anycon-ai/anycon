// 「以网页打开」按钮（ADR-62，docs/spec/web.md § 4.6 / § 4.7）：在新标签页里经目录预览打开节点上的一个 HTML 文件。
// 文件预览的头部和「改动」视图的文件行都用它。页面的脚本在预览 origin 里运行，不在 Web UI 里。
import { ExternalLink } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { describePreviewError } from '@/features/preview/errors'
import { openDirPreview } from '@/features/preview/openDir'
import { toast } from '@/stores/ui'

/** 和下载按钮一样的样式。 */
const BUTTON = 'inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-xs text-fg-subtle hover:bg-bg-hover hover:text-fg'

export interface OpenWebButtonProps {
  nodeId: string
  /** 文件浏览的路径（`<项目名>/<相对路径>`）。 */
  path: string
  /** `/api/config.preview_origin_template`（节点支持目录预览时才给）。 */
  template: string
  /** 从哪个会话打开的（daemon 只用于展示和审计）。 */
  sessionId?: string
  /** 只显示图标（列表行里）；缺省时宽屏上图标后面跟文字。 */
  iconOnly?: boolean
  /** 读屏念的名字；缺省是「以网页打开」。列表里每行一个按钮时带上文件名。 */
  label?: string
}

export function OpenWebButton({ nodeId, path, template, sessionId, iconOnly = false, label }: OpenWebButtonProps) {
  const { t } = useTranslation()
  return (
    <button
      type="button"
      className={BUTTON}
      onClick={() => void openDirPreview({ nodeId, fsPath: path, template, sessionId, waitingText: t('markdown.opening'), onError: (e) => toast.error(describePreviewError(e, t, nodeId)) })}
      aria-label={label ?? t('files.openWeb')}
      title={t('files.openWebHint')}
      data-testid="file-open-web"
    >
      <ExternalLink className="size-3.5" aria-hidden />
      {/* 窄屏上只有图标：头部还要放文件名 */}
      {iconOnly ? null : <span className="hidden sm:inline">{t('files.openWeb')}</span>}
    </button>
  )
}
