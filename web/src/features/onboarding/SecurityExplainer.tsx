// 「它是怎么保证安全的？」：用连接图分五幕讲配对和加密通道（spec/web.md § 4.2.1，DESIGN.md「进度图和讲解动画」）。
// 打开后自动播一遍、停在最后一幕，不循环；每一幕的字幕都是可以点的按钮，点了就停在那一幕；「重播」从头再来。
// 减弱动效时不自动播，直接是最后一幕的静态图，五句字幕照常列出。措辞按 ADR-32：hub 只看到元数据，Web UI 的代码由 hub 下发。
import { useEffect, useState } from 'react'
import { RotateCcw, ShieldCheck } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Dialog } from '@/ui/Overlay'
import { ConnectionDiagram } from './ConnectionDiagram'
import { SCENES, type Scene } from './diagram'
import { useReducedMotion } from './usePairView'

/** 每一幕停留多久（ms）：够把这一幕里先后出场的部件放完，再留一点时间读字幕。 */
export const SCENE_MS: Record<Scene, number> = { install: 2200, code: 2200, derive: 3200, handshake: 3200, use: 3000 }

const PRIVACY_DOC = {
  en: 'https://github.com/anycon-ai/anycon/blob/main/docs/privacy.md',
  zh: 'https://github.com/anycon-ai/anycon/blob/main/docs/privacy.zh-CN.md',
}

export function SecurityExplainer() {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <>
      <Button variant="ghost" icon={<ShieldCheck className="size-4" />} onClick={() => setOpen(true)} data-testid="security-explainer-open">
        {t('onboarding.security.open')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen} title={t('onboarding.security.title')} closeLabel={t('common.close')} size="lg" testId="security-explainer">
        {open ? <ExplainerBody /> : null}
      </Dialog>
    </>
  )
}

function ExplainerBody() {
  const { t, i18n } = useTranslation()
  const reduced = useReducedMotion()
  const [scene, setScene] = useState<Scene>(reduced ? 'use' : 'install')
  const [playing, setPlaying] = useState(!reduced)
  // 重播时换一个 key，图上的部件全部重新出场
  const [run, setRun] = useState(0)

  useEffect(() => {
    if (!playing) return
    const id = setTimeout(() => {
      const next = SCENES[SCENES.indexOf(scene) + 1]
      if (next) setScene(next)
      else setPlaying(false)
    }, SCENE_MS[scene])
    return () => clearTimeout(id)
  }, [playing, scene])

  const replay = (): void => {
    setRun((n) => n + 1)
    setScene('install')
    setPlaying(!reduced)
  }

  return (
    <div className="space-y-4">
      <ConnectionDiagram key={run} view={scene} />
      <ol className="space-y-1" aria-label={t('onboarding.security.steps')}>
        {SCENES.map((s, n) => (
          <li key={s}>
            <button
              type="button"
              aria-current={s === scene ? 'step' : undefined}
              onClick={() => {
                setPlaying(false)
                setScene(s)
              }}
              className={cn('flex w-full items-start gap-2.5 rounded-md px-2.5 py-2 text-left text-sm transition-colors hover:bg-bg-hover', s === scene ? 'bg-accent-subtle text-fg' : 'text-fg-muted')}
              data-testid={`security-scene-${s}`}
            >
              <span className={cn('mt-px grid size-5 shrink-0 place-items-center rounded-full border text-[0.6875rem]', s === scene ? 'border-accent bg-accent text-accent-fg' : 'border-border-strong')}>{n + 1}</span>
              <span>{t(`onboarding.security.scenes.${s}`)}</span>
            </button>
          </li>
        ))}
      </ol>
      <p className="text-xs text-fg-subtle">
        {t('onboarding.security.webCode')}{' '}
        <a href={i18n.language.startsWith('zh') ? PRIVACY_DOC.zh : PRIVACY_DOC.en} target="_blank" rel="noopener noreferrer" className="text-accent-text hover:underline">
          {t('onboarding.security.privacy')}
        </a>
      </p>
      <div className="flex justify-end">
        <Button variant="ghost" icon={<RotateCcw className="size-4" />} onClick={replay} data-testid="security-replay">
          {t('onboarding.security.replay')}
        </Button>
      </div>
    </div>
  )
}
