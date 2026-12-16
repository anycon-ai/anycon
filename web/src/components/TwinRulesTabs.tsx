// Twin、规则、流程的标签，放在页面顶栏里代替面包屑（spec/web.md § 14.8）。
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useLibraryNodes } from '@/features/flows/library/store'
import { useRulesAvailable } from '@/features/rules/store'
import { useTwinAvailable } from '@/features/twin/store'
import { cn } from '@/ui/cn'

/**
 * 是一组链接而不是 Radix Tabs：各页有自己的地址，书签、通知落点和「引用的规则」链接照旧能直达。
 * 当前页的标签总在，其余标签按节点支持的能力显示（§ 14.8、§ 17.4）。
 */
export function TwinRulesTabs({ current }: { current: 'twin' | 'rules' | 'flows' }) {
  const { t } = useTranslation()
  const flows = useLibraryNodes().length > 0 || current === 'flows'
  const twin = useTwinAvailable() || current === 'twin'
  const rules = useRulesAvailable() || current === 'rules'
  const tab = (on: boolean): string =>
    cn(
      'flex items-center border-b-2 px-2 text-sm font-medium whitespace-nowrap',
      on ? 'border-accent text-fg-strong' : 'border-transparent text-fg-muted hover:text-fg',
    )
  return (
    <nav aria-label={t('twin.title')} className="-mb-px flex min-w-0 flex-1 items-stretch gap-1 self-stretch" data-testid="twin-rules-tabs">
      {twin ? (
        <Link to="/twin" aria-current={current === 'twin' ? 'page' : undefined} className={tab(current === 'twin')} data-testid="twin-rules-tab-twin">
          {t('twin.title')}
        </Link>
      ) : null}
      {rules ? (
        <Link to="/rules" aria-current={current === 'rules' ? 'page' : undefined} className={tab(current === 'rules')} data-testid="twin-rules-tab-rules">
          {t('rules.title')}
        </Link>
      ) : null}
      {flows ? (
        <Link to="/flows" aria-current={current === 'flows' ? 'page' : undefined} className={tab(current === 'flows')} data-testid="twin-rules-tab-flows">
          {t('flows.title')}
        </Link>
      ) : null}
    </nav>
  )
}
