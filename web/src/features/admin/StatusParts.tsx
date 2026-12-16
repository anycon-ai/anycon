// 概览和系统页共用的小块：一个数字的格子、依赖的状态标记、键值列表。
import type { ReactNode } from 'react'
import type { TFunction } from 'i18next'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { ApiAdminDependency } from '@/api/types'
import { Card, Chip, type Tone } from '@/ui/Misc'
import { dependencyState, type DependencyState } from './health'

const STATE_TONE: Record<DependencyState, Tone> = { ok: 'success', error: 'danger', unused: 'neutral', not_configured: 'neutral' }

export function dependencyName(t: TFunction, name: string): string {
  return t(`admin.deps.names.${name}`, { defaultValue: name })
}

export function DependencyChip({ dep }: { dep: ApiAdminDependency }) {
  const { t } = useTranslation()
  const state = dependencyState(dep)
  return (
    <Chip tone={STATE_TONE[state]} dataState={state} testId={`admin-dep-state-${dep.name}`}>
      {t(`admin.deps.state.${state}`)}
    </Chip>
  )
}

/** 一个数字：标签在上、值在下；给了 `to` 就整块可点（去账号表的某个过滤视图）。 */
export function StatTile({ label, value, testId, to }: { label: string; value: number; testId: string; to?: { to: string; search?: Record<string, unknown> } }) {
  const { i18n } = useTranslation()
  const body = (
    <>
      <span className="block text-xs text-fg-muted">{label}</span>
      <span className="mt-1 block text-2xl font-semibold text-fg-strong" data-testid={`${testId}-value`}>
        {new Intl.NumberFormat(i18n.language).format(value)}
      </span>
    </>
  )
  return (
    <Card className="min-w-0" testId={testId}>
      {to ? (
        <Link to={to.to} search={to.search as never} className="block rounded-lg p-3 hover:bg-bg-hover">
          {body}
        </Link>
      ) : (
        <div className="p-3">{body}</div>
      )}
    </Card>
  )
}

/** 带标题的一组键值。 */
export function KvCard({ title, rows, testId, children }: { title: string; rows: readonly (readonly [label: string, value: ReactNode, key?: string])[]; testId?: string; children?: ReactNode }) {
  return (
    <Card className="min-w-0" testId={testId}>
      <h2 className="border-b border-border px-4 py-2.5 text-sm font-medium">{title}</h2>
      {rows.length > 0 ? (
        <dl className="divide-y divide-border">
          {rows.map(([label, value, key]) => (
            <div key={key ?? label} className="flex items-baseline justify-between gap-4 px-4 py-2 text-sm" data-testid={key ? `admin-kv-${key}` : undefined}>
              <dt className="text-fg-muted">{label}</dt>
              <dd className="min-w-0 text-right tabular-nums">{value}</dd>
            </div>
          ))}
        </dl>
      ) : null}
      {children}
    </Card>
  )
}
