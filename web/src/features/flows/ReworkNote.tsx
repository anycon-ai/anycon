// 返工运行从哪里来、人写了要改什么（spec/web.md § 17.2、§ 17.3）：运行卡片和验收页共用。
import { useTranslation } from 'react-i18next'
import type { FlowRework } from '@/protocol'
import { Disclosure } from '@/ui/Disclosure'
import { shortSha } from './rework'

/** `diff`：页面上正在显示的改动就是从那个提交算起的。`note` 是 `flow.run_get` 的 `rework_note`，按发出去的纯文字显示。 */
export function ReworkNote({ rework, note, diff = false }: { rework: FlowRework; note?: string | null; diff?: boolean }) {
  const { t } = useTranslation()
  return (
    <div className="space-y-1 text-sm" data-testid="flow-rework">
      <p className="text-fg-muted" title={rework.sha}>
        {t(diff ? 'flows.rework.changesSince' : 'flows.rework.of', { sha: shortSha(rework.sha) })}
      </p>
      {note ? (
        <Disclosure title={t('flows.rework.asked')} data-testid="flow-rework-toggle">
          <p className="rounded-md border border-border p-3 whitespace-pre-wrap [overflow-wrap:anywhere] [unicode-bidi:plaintext]" data-testid="flow-rework-note">
            {note}
          </p>
        </Disclosure>
      ) : null}
    </div>
  )
}
