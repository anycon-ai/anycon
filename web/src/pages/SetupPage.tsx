import { useCallback, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { Check, Download, Link2, PartyPopper } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { CenterLayout } from '@/components/CenterLayout'
import { PairForm } from '@/components/PairForm'
import { ConnectionDiagram } from '@/features/onboarding/ConnectionDiagram'
import { usePairView } from '@/features/onboarding/usePairView'
import type { PairPhase } from '@/features/pairing/usePairing'
import { AfterPairSteps } from '@/features/setup/AfterPairSteps'
import { InstallCommands } from '@/features/setup/InstallCommands'
import { useLinkCode } from '@/features/pairing/useLinkCode'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Card } from '@/ui/Misc'

/**
 * 首次向导：装 daemon → 配对 → 完成（每步可跳过，spec/web.md § 4.2）。
 * 一台节点都没有时，配对这一步的「先进去看看」记下 `setupSkipped`、进主界面：那里的零节点首页同样能安装和配对（§ 4.2.1），
 * 之后打开 `/` 也不再回到这里。
 */
export function SetupPage({ code: legacyCode }: { code?: string }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const linkCode = useLinkCode('/setup', legacyCode)
  const [step, setStep] = useState<1 | 2 | 3>(linkCode ? 2 : 1)
  const [pairedId, setPairedId] = useState<string | null>(null)
  // 刚配好一台节点：先问要不要设口令，再问要不要开通知（都可跳过），然后才是「完成」
  const [asked, setAsked] = useState(false)
  const askedDone = useCallback(() => setAsked(true), [])
  const [phase, setPhase] = useState<PairPhase>('idle')
  const view = usePairView(phase)
  const nodeCount = useNodes((s) => s.order.length)
  const setPrefs = usePrefs((s) => s.set)

  return (
    <CenterLayout wide>
      <ol className="mb-5 flex items-center justify-center gap-2 text-xs" aria-label={t('setup.steps')}>
        {[1, 2, 3].map((n) => (
          <li key={n} className={cn('flex items-center gap-2', n === step ? 'font-semibold text-fg' : 'text-fg-muted')}>
            <span className={cn('grid size-5 place-items-center rounded-full border text-[0.6875rem]', n < step ? 'border-success bg-success text-success-fg' : n === step ? 'border-accent text-accent-text' : 'border-border-strong')}>
              {n < step ? <Check className="size-3" /> : n}
            </span>
            {t(`setup.step${n}`)}
            {n < 3 ? <span className="h-px w-6 bg-border-strong" /> : null}
          </li>
        ))}
      </ol>

      <Card className="p-5" testId="setup-card">
        {step === 1 ? (
          <div className="space-y-4">
            <div className="flex items-center gap-2">
              <Download className="size-5 text-accent-text" />
              <h1 className="text-lg font-semibold">{t('setup.installTitle')}</h1>
            </div>
            <p className="text-sm text-fg-muted">{t('setup.installBody')}</p>
            <InstallCommands />
            <div className="flex justify-between gap-2">
              <Button variant="ghost" onClick={() => setStep(2)}>
                {t('setup.skip')}
              </Button>
              <Button variant="primary" onClick={() => setStep(2)} data-testid="setup-next">
                {t('setup.installed')}
              </Button>
            </div>
          </div>
        ) : null}

        {step === 2 ? (
          <div className="space-y-4">
            <div className="flex items-center gap-2">
              <Link2 className="size-5 text-accent-text" />
              <h1 className="text-lg font-semibold">{t('setup.pairTitle')}</h1>
            </div>
            <p className="text-sm text-fg-muted">
              {t('setup.pairBody')} <code className="rounded bg-bg-muted px-1.5 py-0.5 font-mono text-[0.8125rem]">anycon pair</code>
            </p>
            <ConnectionDiagram view={view} className="mx-auto max-w-sm" />
            <div className="mx-auto max-w-xs pt-1">
              <PairForm
                initialCode={linkCode}
                fromLink={!!linkCode}
                onPhase={setPhase}
                onPaired={(id) => {
                  setPairedId(id)
                  setStep(3)
                }}
              />
            </div>
            <div className="flex justify-between">
              <Button variant="ghost" onClick={() => setStep(1)}>
                {t('common.back')}
              </Button>
              {nodeCount > 0 ? (
                <Button variant="ghost" onClick={() => setStep(3)}>
                  {t('setup.skip')}
                </Button>
              ) : (
                <Button
                  variant="ghost"
                  data-testid="setup-skip-to-app"
                  onClick={() => {
                    setPrefs({ setupSkipped: true })
                    void navigate({ to: '/inbox' })
                  }}
                >
                  {t('setup.skipToApp')}
                </Button>
              )}
            </div>
          </div>
        ) : null}

        {step === 3 && pairedId && !asked ? (
          <div className="space-y-4">
            {/* 配对成功那一刻图还在追真实进度：留着它，让通道亮起来 */}
            <ConnectionDiagram view={view} className="mx-auto max-w-sm" />
            <AfterPairSteps nodeId={pairedId} onDone={askedDone} />
          </div>
        ) : null}

        {step === 3 && (!pairedId || asked) ? (
          <div className="space-y-4 text-center">
            <PartyPopper className="mx-auto size-10 text-accent-text" strokeWidth={1.5} />
            <h1 className="text-lg font-semibold">{t('setup.doneTitle')}</h1>
            <p className="text-sm text-fg-muted">{t('setup.doneBody')}</p>
            <Button
              variant="primary"
              size="lg"
              data-testid="setup-finish"
              onClick={() => {
                const order = useNodes.getState().order
                const id = pairedId ?? order[0]
                if (id) void navigate({ to: '/n/$node', params: { node: shortNodeId(id, order) } })
                else void navigate({ to: '/' })
              }}
            >
              {t('setup.open')}
            </Button>
          </div>
        ) : null}
      </Card>
    </CenterLayout>
  )
}
