// 「读文件」调用那一行下面展开的图片（docs/spec/web.md § 4.6「读文件的图片」）：点了才经 `session.read_file` 一块一块取，
// 显示成 `blob:` 图片，点了看大图。路径由 daemon 从它存的事件里取，这里只给调用的 id。
import { useState, type ReactNode } from 'react'
import { AlertTriangle, ImageOff, RefreshCw } from 'lucide-react'
import type { TFunction } from 'i18next'
import { useTranslation } from 'react-i18next'
import { IMAGE_CHUNK_BYTES, IMAGE_MAX_BYTES, readToolImage } from '@/features/files/api'
import { describeFsError } from '@/features/files/errors'
import { ViewableImage } from '@/features/attachments/ui/ViewableImage'
import { useAsync, useObjectUrl } from '@/features/files/hooks'
import { baseName } from '@/features/files/paths'
import { formatBytes } from '@/lib/format'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Spinner } from '@/ui/Misc'

/** daemon 只回这四种图片（按文件头判断），`blob:` 的类型也按文件头定。 */
export function imageMime(bytes: Uint8Array): string {
  const at = (i: number, ...want: number[]): boolean => want.every((b, k) => bytes[i + k] === b)
  if (at(0, 0x89, 0x50, 0x4e, 0x47)) return 'image/png'
  if (at(0, 0xff, 0xd8, 0xff)) return 'image/jpeg'
  if (at(0, 0x47, 0x49, 0x46, 0x38)) return 'image/gif'
  if (at(0, 0x52, 0x49, 0x46, 0x46) && at(8, 0x57, 0x45, 0x42, 0x50)) return 'image/webp'
  return 'application/octet-stream'
}

/** `session.read_file` 失败的一句话：daemon 的 `data.reason` 有自己的说法，其余照文件浏览。 */
export function describeToolImageError(e: unknown, t: TFunction): string {
  const reason = e instanceof RpcCallError ? e.reason : undefined
  if (reason === 'unsupported_type' || reason === 'not_read' || reason === 'not_file_read') return t(`tool.image.errors.${reason}`)
  if (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'not_found') return t('tool.image.errors.not_found')
  return describeFsError(e, t)
}

export function ToolImage({ nodeId, sessionId, toolCallId, path }: { nodeId: string; sessionId: string; toolCallId: string; path: string }) {
  const { t } = useTranslation()
  const [progress, setProgress] = useState<{ loaded: number; total: number } | null>(null)
  const { state, retry } = useAsync(`${nodeId}\0${sessionId}\0${toolCallId}`, (signal) => readToolImage(nodeId, sessionId, toolCallId, { signal, onProgress: (loaded, total) => setProgress({ loaded, total }) }))
  const ready = state.status === 'ready' ? state.data : null
  const bytes = ready && !ready.truncated ? ready.bytes : null
  const url = useObjectUrl(bytes, bytes ? imageMime(bytes) : '')
  const [failed, setFailed] = useState(false)
  let body: ReactNode
  if (ready?.truncated)
    body = (
      <Message testId="tool-image-too-large" icon={<ImageOff className="size-6 text-fg-subtle" aria-hidden />}>
        {t('files.imageTooLarge', { size: formatBytes(ready.total), limit: formatBytes(IMAGE_MAX_BYTES) })}
      </Message>
    )
  else if (state.status === 'error')
    body = (
      <Message testId="tool-image-error" icon={<AlertTriangle className="size-6 text-warning" aria-hidden />} role="alert">
        <span>{describeToolImageError(state.error, t)}</span>
        <Button
          variant="outline"
          size="sm"
          icon={<RefreshCw className="size-4" />}
          onClick={() => {
            setProgress(null)
            retry()
          }}
          data-testid="tool-image-retry"
        >
          {t('files.retry')}
        </Button>
      </Message>
    )
  else if (failed)
    body = (
      <Message testId="tool-image-failed" icon={<ImageOff className="size-6 text-fg-subtle" aria-hidden />}>
        {t('files.imageFailed')}
      </Message>
    )
  else if (url && bytes)
    body = (
      <div className="scroll-thin flex max-h-[32rem] justify-center overflow-auto bg-bg-muted p-3">
        <ViewableImage image={{ url, name: baseName(path), mime: imageMime(bytes), bytes: bytes.length }} className="block" testId="tool-image-open">
          <img src={url} alt={baseName(path)} decoding="async" referrerPolicy="no-referrer" className="max-w-full object-contain" data-testid="tool-image" onError={() => setFailed(true)} />
        </ViewableImage>
      </div>
    )
  else body = <Loading progress={progress && progress.total > IMAGE_CHUNK_BYTES ? progress : null} />
  return (
    <div className="mt-1 flex overflow-hidden rounded-lg border border-border" data-testid="tool-image-panel">
      <div className="flex min-w-0 flex-1 flex-col">{body}</div>
    </div>
  )
}

function Message({ children, icon, testId, role }: { children: ReactNode; icon: ReactNode; testId: string; role?: 'alert' }) {
  return (
    <div className="flex flex-col items-center justify-center gap-2 p-4 text-center text-sm text-fg-muted [&>svg]:stroke-[1.5]" data-testid={testId} role={role}>
      {icon}
      {children}
    </div>
  )
}

/**
 * 取图片时的进度（大图显示读了多少）。不用文件浏览的 `Loading`：那个模块引了路由，消息组件不该依赖路由
 * （测试里 mock 路由的模块会因为导入顺序而失效）。
 */
function Loading({ progress }: { progress: { loaded: number; total: number } | null }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-col items-center justify-center gap-2 p-4 text-sm text-fg-muted" role="status" aria-busy="true" data-testid="tool-image-loading">
      <div className="flex items-center gap-2">
        <Spinner />
        {progress ? t('files.loadingProgress', { loaded: formatBytes(progress.loaded), total: formatBytes(progress.total) }) : t('files.loading')}
      </div>
      {progress ? <progress className="h-1.5 w-48 max-w-full accent-accent" value={progress.loaded} max={progress.total} aria-label={t('files.loading')} /> : null}
    </div>
  )
}
