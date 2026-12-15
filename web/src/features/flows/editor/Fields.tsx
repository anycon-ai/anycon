import { createContext, useContext, useId, useState, type ReactNode, type Ref } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowIssue } from '@/protocol'
import { Field, Input, Select, Textarea } from '@/ui/Field'
import { utf8Bytes } from '@/features/todos/validate'
import { issueTarget, issueText, knownIssue, missing, type Missing } from '../model/issues'

/**
 * 节点报告的问题；`warning` 是提醒（不挡保存）。错误里 `missing` 说明它是必填项还空着（「待填写」），没有就是填错了（「需要修改」）。
 */
export type Problem = FlowIssue & { missing?: Missing; warning?: boolean }

export function annotate(flow: Flow, issues: FlowIssue[], warnings: FlowIssue[] = []): Problem[] {
  return issues.map(i => warnings.includes(i) ? { ...i, warning: true } : { ...i, missing: missing(flow, i) })
}

export const Issues = createContext<Problem[]>([])

/** 一个字段上的问题：`error` 是填错了的原因，`todo` 是还空着的必填项。空着的不标红，只在字段下面说缺什么。 */
export function useProblems(path?: string) {
  const { t } = useTranslation()
  const found = useContext(Issues).filter(i => knownIssue(i) && i.code !== 'ungated_map' && issueTarget(i).path === path)
  const text = (list: Problem[]) => [...new Set(list.map(i => i.missing ? t(`flows.missing.${i.missing}`) : issueText(t, i)))].join(' ')
  return { error: text(found.filter(i => !i.missing)), todo: text(found.filter(i => i.missing)) }
}

export function Problems({ path }: { path: string }) {
  const { error, todo } = useProblems(path)
  return <>
    {error && <p className="text-xs text-danger">{error}</p>}
    {todo && <p className="text-xs text-fg-muted">{todo}</p>}
  </>
}

interface Props {
  label: string
  path?: string
  value?: string | null
  onChange: (value: string) => void
  onBlur?: () => void
  hint?: string
  error?: string
  readOnly?: boolean
  list?: string
  bytes?: number
  placeholder?: string
  inputRef?: Ref<HTMLInputElement>
  children?: ReactNode
}

export function Control({ label, path, value, onChange, onBlur, hint, error, list, bytes, children, readOnly, placeholder, inputRef }: Props) {
  const { t } = useTranslation()
  const id = useId()
  const problem = useProblems(path)
  const props = { id, value: value ?? '', onBlur, 'aria-invalid': !!(problem.error || error) }
  return <Field htmlFor={id} label={label} hint={[problem.todo, hint].filter(Boolean).join(' ') || undefined} error={error || problem.error}>
    {children ? <Select {...props} onChange={e => onChange(e.target.value)}>{children}</Select>
      : bytes ? <>
        <Textarea {...props} rows={4} onChange={e => onChange(e.target.value)} />
        <p className="text-xs text-fg-muted">{t('flows.bytes', { n: utf8Bytes(value ?? ''), max: bytes })}</p>
      </> : <Input {...props} ref={inputRef} placeholder={placeholder} readOnly={readOnly} list={list} onChange={e => onChange(e.target.value)} />}
  </Field>
}

export function Count({ label, path, value, min = 1, max, change, onBlur }: {
  label: string; path: string; value: number; min?: number; max: number; change: (value: number) => void; onBlur?: () => void
}) {
  const id = useId()
  const { t } = useTranslation()
  const problem = useProblems(path)
  const valid = Number.isInteger(value) && min <= value && value <= max
  return <Field htmlFor={id} label={label} hint={problem.todo || undefined} error={valid ? problem.error : t('flows.range', { min, max })}>
    <Input id={id} onBlur={onBlur} type="number" min={min} max={max} value={value} aria-invalid={!valid || !!problem.error}
      onChange={e => change(Number(e.target.value))} />
  </Field>
}

export function Identifier({ value, change, taken, path = 'id', label }: {
  value: string; change: (id: string) => void; taken: string[]; path?: string; label?: string
}) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState<string>()
  const id = draft ?? value
  const valid = /^[a-z0-9_]{1,32}$/.test(id) && (id === value || !taken.includes(id))
  function commit() {
    if (valid && id !== value) change(id)
    setDraft(undefined)
  }
  return <div onKeyDown={e => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) commit() }}>
    <Control label={label ?? t('flows.id')} path={path} value={id} onChange={setDraft} onBlur={commit}
      error={!valid ? t('flows.issue.id') : undefined} hint={label ? undefined : t('flows.idHint')} />
  </div>
}

export const section = 'text-xs font-semibold uppercase tracking-wide text-fg-muted'
export const group = 'min-w-0 space-y-2 rounded-md border border-border p-3'
/** 两列的表单：窄屏一列；`wide` 的字段占满一行。 */
export const grid = 'grid min-w-0 gap-3 sm:grid-cols-2'
export const wide = 'min-w-0 sm:col-span-2'

/** 「更多」的开关：去掉浏览器自带的三角，换成会转的箭头。 */
export const moreSummary = 'inline-flex min-h-8 cursor-pointer list-none items-center gap-1 rounded-md pr-1 text-[0.8125rem] font-medium text-fg-muted hover:text-fg pointer-coarse:min-h-11 [&::-webkit-details-marker]:hidden'
