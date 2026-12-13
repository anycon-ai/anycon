import { createContext, useContext, useId, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowIssue } from '@/protocol'
import { Field, Input, Select, Textarea } from '@/ui/Field'
import { utf8Bytes } from '@/features/todos/validate'
import { issueTarget, issueText, knownIssue } from '../model/issues'

export const Issues = createContext<FlowIssue[]>([])
export function useProblems(path?: string) {
  const { t } = useTranslation()
  return useContext(Issues).filter(i => knownIssue(i) && i.code !== 'ungated_map' && issueTarget(i).path === path).map(i => issueText(t, i)).join(' ')
}

export function Problems({ path }: { path: string }) {
  const text = useProblems(path)
  return text ? <p className="text-xs text-danger">{text}</p> : null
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
  children?: ReactNode
}

export function Control({ label, path, value, onChange, onBlur, hint, error, list, bytes, children, readOnly }: Props) {
  const { t } = useTranslation()
  const id = useId()
  const problem = useProblems(path)
  const props = { id, value: value ?? '', onBlur, 'aria-invalid': !!(problem || error) }
  return <Field htmlFor={id} label={label} hint={hint} error={error || problem}>
    {children ? <Select {...props} onChange={e => onChange(e.target.value)}>{children}</Select>
      : bytes ? <>
        <Textarea {...props} rows={4} onChange={e => onChange(e.target.value)} />
        <p className="text-xs text-fg-muted">{t('flows.bytes', { n: utf8Bytes(value ?? ''), max: bytes })}</p>
      </> : <Input {...props} readOnly={readOnly} list={list} onChange={e => onChange(e.target.value)} />}
  </Field>
}

export function Count({ label, path, value, min = 1, max, change, onBlur }: {
  label: string; path: string; value: number; min?: number; max: number; change: (value: number) => void; onBlur?: () => void
}) {
  const id = useId()
  const { t } = useTranslation()
  const problem = useProblems(path)
  const valid = Number.isInteger(value) && min <= value && value <= max
  return <Field htmlFor={id} label={label} error={valid ? problem : t('flows.range', { min, max })}>
    <Input id={id} onBlur={onBlur} type="number" min={min} max={max} value={value} aria-invalid={!valid || !!problem}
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
