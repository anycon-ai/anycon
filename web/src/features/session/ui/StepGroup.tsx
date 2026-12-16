// 收起的连续步骤（docs/spec/web.md § 4.6「连续步骤」）：结束的一段是一行摘要，进行中的一段把较早的收在「前面还有 N 步」后面。
// 展开状态放在消息流那一层（按这一段第一行的 key 记），行被虚拟化卸掉再装回来也不丢。
import { createContext, useContext, useEffect, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import type { StepSummary } from '../steps'
import { STEP_ROW, STEP_WRAP, StepChevron, StepIcon, stepTone } from './Messages'
import { STEPS_ICON } from './toolIcons'

export interface StepGroupsState {
  open: ReadonlySet<string>
  setOpen: (id: string, open: boolean) => void
}

export const StepGroupsContext = createContext<StepGroupsState | null>(null)

/** 这一段展开了没有；没有外层的状态（单独渲染时）就用自己的。 */
function useGroupOpen(id: string, focus: boolean): [boolean, (open: boolean) => void] {
  const ctx = useContext(StepGroupsContext)
  const [own, setOwn] = useState(false)
  const open = ctx ? ctx.open.has(id) : own
  const setOpen = ctx ? (v: boolean) => ctx.setOpen(id, v) : setOwn
  // 搜索命中落在收起的一段里：自动展开（和「已回退的消息」一样）
  useEffect(() => {
    if (focus) setOpen(true)
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 只在被定位时展开一次
  }, [focus])
  return [open, setOpen]
}

export interface StepItem {
  key: string
  node: ReactNode
}

/** 「12 步 · 读取 5 · 搜索 3 · 运行 2」和整句「12 步：读取 5，搜索 3，运行 2」。 */
export function useSummaryText(s: StepSummary): { visible: string; sentence: string; failed: string | null } {
  const { t } = useTranslation()
  const steps = t('steps.count', { count: s.total })
  const parts = s.parts.map((p) => t('steps.part', { kind: t(`steps.kind.${p.kind}`), count: p.count }))
  const failed = s.failed > 0 ? t('steps.failed', { count: s.failed }) : null
  return {
    visible: [steps, ...parts].join(' · '),
    sentence: t('steps.sentence', { steps, parts: [...parts, ...(failed ? [failed] : [])].join(t('steps.sep')) }),
    failed,
  }
}

/** 结束的一段：一行摘要，展开是原来的那些行（缩进一级，左边一条竖线，和展开的子 agent 一样）。 */
export function StepGroup({ id, summary, items, focus }: { id: string; summary: StepSummary; items: StepItem[]; focus: boolean }) {
  const [open, setOpen] = useGroupOpen(id, focus)
  const text = useSummaryText(summary)
  return (
    <div className="text-sm" data-testid="step-group" data-state={open ? 'open' : 'closed'}>
      <div className={STEP_WRAP}>
        <button type="button" className={cn(STEP_ROW, stepTone(false))} aria-expanded={open} aria-label={text.sentence} onClick={() => setOpen(!open)}>
          <StepIcon icon={STEPS_ICON} spinning={summary.running} />
          <span className="min-w-0 truncate">{text.visible}</span>
          {/* 失败放最后，红字之外还有「失败」这个词 */}
          {text.failed ? <> <span className="shrink-0 text-danger" data-testid="step-group-failed">· {text.failed}</span></> : null}
          <StepChevron open={open} />
        </button>
      </div>
      {open ? (
        <div className="ml-1.5 mt-1 space-y-1 border-l-2 border-border pl-3" data-testid="step-group-rows">
          {items.map((it) => (
            <div key={it.key}>{it.node}</div>
          ))}
        </div>
      ) : null}
    </div>
  )
}

/** 进行中的一段：较早的几步收在「前面还有 N 步」后面，最近的 3 步和在跑的、失败的照常显示。 */
export function LiveSteps({ id, items, hidden, focus }: { id: string; items: (StepItem & { hidden: boolean })[]; hidden: number; focus: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useGroupOpen(id, focus)
  return (
    <div className="space-y-1 text-sm" data-testid="step-group" data-live="true" data-state={open ? 'open' : 'closed'}>
      <div className={STEP_WRAP}>
        <button type="button" className={cn(STEP_ROW, stepTone(false))} aria-expanded={open} onClick={() => setOpen(!open)}>
          <StepIcon icon={STEPS_ICON} />
          <span className="min-w-0 truncate">{t('steps.earlier', { count: hidden })}</span>
          <StepChevron open={open} />
        </button>
      </div>
      {items.map((it) => (open || !it.hidden ? <div key={it.key}>{it.node}</div> : null))}
    </div>
  )
}
