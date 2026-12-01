import { useEffect, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { CenterLayout } from '@/components/CenterLayout'
import { PairForm } from '@/components/PairForm'
import { ConnectionDiagram } from '@/features/onboarding/ConnectionDiagram'
import { usePairView, useReducedMotion } from '@/features/onboarding/usePairView'
import { useLinkCode } from '@/features/pairing/useLinkCode'
import type { PairPhase } from '@/features/pairing/usePairing'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { Card } from '@/ui/Misc'

/** 配对成功后，连接图走到「通道亮起」之后再停留多久才进节点（ms）：让那一下看得见。 */
const DONE_HOLD_MS = 900

/** `code`：旧版链接的 `?code=`；现在的链接把短码放在 `#code=`（不发给 hub），由 `useLinkCode` 读取。 */
export function PairPage({ code: legacyCode }: { code?: string }) {
  const { t } = useTranslation()
  const linkCode = useLinkCode('/pair', legacyCode)
  const navigate = useNavigate()
  const hasNodes = useNodes((s) => s.order.length > 0)
  const [phase, setPhase] = useState<PairPhase>('idle')
  const [pairedId, setPairedId] = useState<string | null>(null)
  const view = usePairView(phase)
  const reduced = useReducedMotion()

  // 图比真实进度慢一点（每一步至少停留一会儿）：等它走到 `done` 再进节点
  useEffect(() => {
    if (!pairedId || view !== 'done') return
    const id = setTimeout(() => {
      const order = useNodes.getState().order
      void navigate({ to: '/n/$node', params: { node: shortNodeId(pairedId, order) } })
    }, reduced ? 0 : DONE_HOLD_MS)
    return () => clearTimeout(id)
  }, [pairedId, view, reduced, navigate])

  return (
    <CenterLayout>
      <Card className="p-5">
        <h1 className="text-lg font-semibold">{t('pair.title')}</h1>
        <p className="mt-1 mb-4 text-sm text-fg-muted">{t('pair.subtitle')}</p>
        <ConnectionDiagram view={view} className="mb-4" />
        <PairForm initialCode={linkCode} fromLink={!!linkCode} onPhase={setPhase} onPaired={setPairedId} />
      </Card>
      {hasNodes ? (
        <div className="mt-4 text-center">
          <Button variant="ghost" onClick={() => void navigate({ to: '/' })}>
            {t('common.cancel')}
          </Button>
        </div>
      ) : null}
    </CenterLayout>
  )
}
