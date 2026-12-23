// 后台 shell 的输出（docs/spec/web.md § 4.6 的 `task`）：点开才读，任务在跑时每隔几秒再读一次，结束时补读最后一次。
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { SessionTaskOutputResult } from '@/protocol'
import { isTransient } from '@/features/files/hooks'
import { describeErrorIn } from '@/lib/errors'
import { formatBytes } from '@/lib/format'
import { Spinner } from '@/ui/Misc'
import { plainOutput, readTaskOutput } from '../taskControl'
import type { TaskControl } from './taskControlContext'

/** 任务在跑时多久读一次。一次最多 8 KiB，不用推送。 */
export const TASK_OUTPUT_POLL_MS = 3000
/** 离底部这么近就算停在底部：新输出来了跟着滚。 */
const STICK_PX = 24

export function TaskOutput({ control, taskId, running }: { control: TaskControl; taskId: string; running: boolean }) {
  const { t } = useTranslation()
  const { nodeId, sessionId } = control
  const [result, setResult] = useState<SessionTaskOutputResult | null>(null)
  const [error, setError] = useState<unknown>(null)
  useEffect(() => {
    let stopped = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const again = (): void => {
      if (running && !stopped) timer = setTimeout(tick, TASK_OUTPUT_POLL_MS)
    }
    function tick(): void {
      // 页面在后台时不读，回来之后的下一次接着读
      if (document.visibilityState === 'hidden') return again()
      readTaskOutput(nodeId, sessionId, taskId).then(
        (r) => {
          if (stopped) return
          setResult(r)
          setError(null)
          again()
        },
        (e: unknown) => {
          if (stopped) return
          setError(e)
          // 掉线、超时会好；任务不认识了、agent 不支持不会
          if (isTransient(e)) again()
        },
      )
    }
    tick()
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }, [nodeId, sessionId, taskId, running])

  const text = result ? plainOutput(result.output) : ''
  const pre = useRef<HTMLPreElement>(null)
  const stick = useRef(true)
  useLayoutEffect(() => {
    const el = pre.current
    if (el && stick.current) el.scrollTop = el.scrollHeight
  }, [text])

  return (
    <div className="mt-1 text-xs" data-testid="task-output">
      {result && text.trim() !== '' ? (
        <>
          {result.truncated ? (
            <p className="pb-1 text-fg-subtle" data-testid="task-output-truncated">
              {t('task.outputTruncated', { total: formatBytes(result.total_bytes) })}
            </p>
          ) : null}
          <pre
            ref={pre}
            tabIndex={0}
            role="region"
            aria-label={t('task.output')}
            onScroll={(e) => {
              const el = e.currentTarget
              stick.current = el.scrollHeight - el.scrollTop - el.clientHeight <= STICK_PX
            }}
            className="scroll-thin max-h-60 overflow-auto rounded-lg border border-border bg-bg px-3 py-2 font-mono text-xs leading-relaxed whitespace-pre-wrap text-fg-muted [overflow-wrap:anywhere] focus-visible:-outline-offset-2"
            data-testid="task-output-text"
          >
            {text}
          </pre>
        </>
      ) : result ? (
        <p className="text-fg-subtle" data-testid="task-output-empty">
          {t(running ? 'task.outputNone' : 'task.outputEmpty')}
        </p>
      ) : error === null ? (
        <Spinner />
      ) : null}
      {error !== null ? (
        <p className="mt-1 text-fg-subtle" role="status" data-testid="task-output-error">
          {describeErrorIn(error, t, 'task.outputErrors')}
        </p>
      ) : null}
    </div>
  )
}
