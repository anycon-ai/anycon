// 规则页上的一条规则：全文（纯文字）、一行状态和出处，右上角一排图标按钮（编辑、停用 / 启用、删除），
// 决定规则会不会进系统提示的动作（确认、否决、恢复过期的）是文字按钮。
// 待确认的规则的全文一直在卡片上（不截断）：确认的按钮和全文在同一张卡片里，没有不看全文就确认的入口。
// 编辑在卡片里原地展开（表单由页面给）；全文要能选中复制，所以卡片和文字本身不是展开的开关，只有编辑图标是。
import type { ReactNode, Ref } from 'react'
import { useTranslation } from 'react-i18next'
import { CirclePause, CirclePlay, Pencil, Trash2 } from 'lucide-react'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { isStaleRule, statusOf, type ViewRule } from '../store'
import { RuleMeta, RuleText } from './RuleParts'
import { ruleKey, type RuleOps } from './useRuleOps'

/** 展开的卡片：强调色描边；强制色模式下换成系统高亮色的轮廓。 */
export const expandedCard = 'border-accent ring-1 ring-accent forced-colors:outline-2 forced-colors:outline-offset-1 forced-colors:outline-[Highlight] forced-colors:[outline-style:solid]'

/**
 * 卡片在页面上原地展开编辑：`open` 展开（编辑图标），`form` 是展开时放进卡片的表单，`close` 放弃草稿并收起（取消、Esc），
 * `collapse` 再点一次编辑图标（没有改动才收起，有改动就把焦点放回表单），`editRef` 收起后焦点回到编辑图标。
 */
export interface InlineEdit {
  expanded: boolean
  form?: ReactNode
  panelId: string
  open: () => void
  close: () => void
  collapse: () => void
  editRef?: Ref<HTMLButtonElement>
}

export function RuleCard({ rule, showNode, online, ops, check, inline }: { rule: ViewRule; showNode: boolean; online: boolean; ops: RuleOps; check?: { checked: boolean; /** 勾选之后这条规则变了：勾选作废，要读过新版本重新勾。 */ stale?: boolean; onChange: (v: boolean) => void }; inline?: InlineEdit }) {
  const { t } = useTranslation()
  const status = statusOf(rule)
  const stale = isStaleRule(rule)
  const busy = ops.busy.has(ruleKey(rule))
  const off = !online || busy
  const small = 'max-md:min-h-11 max-md:px-4'
  const expanded = !!inline?.expanded
  const confirming = status === 'pending'
  const icon = (label: string, testId: string, onClick: () => void, child: ReactNode, extra?: { expandable?: boolean }) => (
    <Button
      variant="ghost"
      size="icon-sm"
      className="pointer-coarse:size-11"
      aria-label={label}
      title={label}
      disabled={off}
      onClick={onClick}
      data-testid={testId}
      {...(extra?.expandable && inline ? { ref: inline.editRef, 'aria-expanded': expanded, 'aria-controls': expanded ? inline.panelId : undefined } : {})}
    >
      {child}
    </Button>
  )
  const edit = icon(
    t(confirming ? 'rules.actions.editConfirm' : 'rules.actions.edit'),
    confirming ? 'rule-edit-confirm' : 'rule-edit',
    () => (inline ? (expanded ? inline.collapse() : inline.open()) : ops.edit(rule, confirming)),
    <Pencil className="size-4" aria-hidden />,
    { expandable: true },
  )
  return (
    <li className={cn('rounded-lg border bg-surface p-3', status === 'pending' ? 'border-warning/50' : 'border-border', expanded && expandedCard)} data-testid="rule-card" data-rule={rule.id} data-status={status} data-stale={stale ? 'true' : undefined}>
      <div className="flex items-start gap-3">
        {check ? (
          <input
            type="checkbox"
            checked={check.checked}
            onChange={(e) => check.onChange(e.target.checked)}
            aria-label={t('rules.select')}
            className="mt-1 size-4 shrink-0 accent-[var(--accent)] [@media(pointer:coarse)]:size-5"
            data-testid="rule-select"
          />
        ) : null}
        <div className="min-w-0 flex-1 space-y-2">
          {check?.stale ? (
            <p className="rounded-md border border-warning/40 bg-warning-subtle px-2.5 py-1.5 text-sm text-warning" role="status" data-testid="rule-stale">
              {t('rules.changedWhileSelected')}
            </p>
          ) : null}
          <div className="flex items-start gap-2">
            <div className="min-w-0 flex-1 pt-0.5">
              <RuleText text={rule.text} />
            </div>
            <div className="-mt-1 -mr-1 flex shrink-0 items-center" data-testid="rule-actions">
              {edit}
              {status === 'active' ? icon(t('rules.actions.disable'), 'rule-disable', () => void ops.setStatus(rule, 'disabled'), <CirclePause className="size-4" aria-hidden />) : null}
              {status === 'disabled' || status === 'rejected'
                ? icon(t(status === 'disabled' ? 'rules.actions.enable' : 'rules.actions.restore'), 'rule-enable', () => void ops.setStatus(rule, 'active'), <CirclePlay className="size-4" aria-hidden />)
                : null}
              {icon(t('rules.actions.delete'), 'rule-delete', () => ops.remove(rule), <Trash2 className="size-4 text-danger" aria-hidden />)}
            </div>
          </div>
          <RuleMeta rule={rule} showNode={showNode} compact />
          {status === 'pending' || stale ? (
            <div className="flex flex-wrap gap-2 pt-1" data-testid="rule-decisions">
              {status === 'pending' ? (
                <>
                  <Button size="sm" variant="primary" className={small} disabled={off} onClick={() => void ops.setStatus(rule, 'active')} data-testid="rule-confirm">
                    {t('rules.actions.confirm')}
                  </Button>
                  <Button size="sm" variant="secondary" className={small} disabled={off} onClick={() => void ops.setStatus(rule, 'rejected')} data-testid="rule-reject">
                    {t('rules.actions.reject')}
                  </Button>
                </>
              ) : null}
              {stale ? (
                <Button size="sm" variant="primary" className={small} disabled={off} onClick={() => void ops.restore(rule)} data-testid="rule-restore-stale">
                  {t('rules.actions.restoreStale')}
                </Button>
              ) : null}
            </div>
          ) : null}
          {expanded && inline?.form ? (
            <div
              id={inline.panelId}
              role="group"
              aria-label={t(confirming ? 'rules.editor.confirmTitle' : 'rules.editor.editTitle')}
              className="border-t border-border pt-3"
              onKeyDown={(e) => {
                if (e.key === 'Escape' && !e.nativeEvent.isComposing) {
                  e.stopPropagation()
                  inline.close()
                }
              }}
              data-testid="rule-inline-editor"
            >
              {inline.form}
            </div>
          ) : null}
        </div>
      </div>
    </li>
  )
}
