// 零节点首页（spec/web.md § 4.2.1）：这个浏览器还没有节点时，`/inbox` 显示它，而不是「没有等你的事」。
// 先说结果（和 README 同一句），再是两步：在那台电脑上粘贴命令、在这里输入短码。连接图跟着真实的配对进度走；
// 安全原理收在「它是怎么保证安全的？」里。配对成功后就地问口令和通知，然后进节点首页。
import { useCallback, useEffect, useState, type ReactNode } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { PageHeader } from '@/components/PageHeader'
import { PairForm } from '@/components/PairForm'
import type { PairPhase } from '@/features/pairing/usePairing'
import { AfterPairSteps } from '@/features/setup/AfterPairSteps'
import { InstallCommands } from '@/features/setup/InstallCommands'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { Card } from '@/ui/Misc'
import { ConnectionDiagram } from './ConnectionDiagram'
import { SecurityExplainer } from './SecurityExplainer'
import { usePairView } from './usePairView'

/**
 * `onHold(true)`：配对已经开始（或刚配好、还在问口令和通知），请外面继续显示这一页。
 * 节点在配对收尾时就进了 store，外面按「有没有节点」判断的话，这一页会在问完之前被换成「待处理」。
 */
export function GetStarted({ onHold }: { onHold: (hold: boolean) => void }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const [phase, setPhase] = useState<PairPhase>('idle')
  const [pairedId, setPairedId] = useState<string | null>(null)
  const view = usePairView(phase)

  useEffect(() => {
    onHold(pairedId !== null || (phase !== 'idle' && phase !== 'error'))
  }, [pairedId, phase, onHold])

  const finish = useCallback(() => {
    if (!pairedId) return
    onHold(false)
    void navigate({ to: '/n/$node', params: { node: shortNodeId(pairedId, useNodes.getState().order) } })
  }, [pairedId, onHold, navigate])

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="get-started">
      <PageHeader root heading={false} crumbs={[{ label: t('onboarding.title') }]} showNodeStatus={false} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-page-narrow space-y-6 p-4 sm:p-6">
          <header className="space-y-1.5 text-center">
            <h1 className="text-xl font-semibold text-balance">{t('onboarding.headline')}</h1>
            <p className="text-sm text-balance text-fg-muted">{t('onboarding.subline')}</p>
          </header>

          <ConnectionDiagram view={view} className="mx-auto max-w-md" />

          {pairedId ? (
            <Card className="p-5">
              <AfterPairSteps nodeId={pairedId} onDone={finish} />
            </Card>
          ) : (
            <ol className="space-y-4">
              <Step n={1} title={t('onboarding.install.title')}>
                <p className="text-sm text-fg-muted">{t('onboarding.install.body')}</p>
                <InstallCommands />
                <p className="text-xs text-fg-subtle">{t('onboarding.install.agent')}</p>
              </Step>
              <Step n={2} title={t('onboarding.pair.title')}>
                <div className="mx-auto max-w-xs">
                  <PairForm onPhase={setPhase} onPaired={setPairedId} />
                </div>
                <p className="text-xs text-fg-subtle">
                  {t('onboarding.pair.phoneBefore')} <code className="rounded bg-bg-muted px-1 py-0.5 font-mono">anycon pair --qr</code>
                  {t('onboarding.pair.phoneAfter')}
                </p>
              </Step>
            </ol>
          )}

          <div className="flex justify-center">
            <SecurityExplainer />
          </div>
        </div>
      </div>
    </div>
  )
}

function Step({ n, title, children }: { n: number; title: string; children: ReactNode }) {
  return (
    <li>
      <Card className="space-y-3 p-5">
        <h2 className="flex items-center gap-2 text-base font-semibold">
          <span className="grid size-6 shrink-0 place-items-center rounded-full border border-accent text-xs text-accent-text">{n}</span>
          {title}
        </h2>
        {children}
      </Card>
    </li>
  )
}
