import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowCond, FlowRef, FlowTest } from '@/protocol'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { candidates, type Candidate } from '../model/candidates'
import { operators } from '../model/issues'
import { stepLabel } from '../labels'
import { Control, group, Problems } from './Fields'
import { SelectGroup, SelectOption } from '@/ui/Select'

const matches = (c: Candidate, ref?: FlowRef | null) => c.ref.step === ref?.step && c.ref.field === ref.field

export function RefPicker({ flow, options, value, path, label, change }: {
  flow: Flow; options: Candidate[]; value?: FlowRef | null; path: string; label: string; change: (candidate: Candidate) => void
}) {
  const { t } = useTranslation()
  const current = options.find(c => matches(c, value))
  return <Control path={path} value={current ? JSON.stringify(current.ref) : ''} label={label}
    onChange={key => {
      const candidate = options.find(c => JSON.stringify(c.ref) === key)
      if (candidate) change(candidate)
    }}>
    <SelectOption value="" disabled>{value?.step ? value.step + '.' + value.field : t('flows.unset')}</SelectOption>
    {[...Map.groupBy(options, c => c.source)].map(([step, fields], i) => {
      const title = stepLabel(t, flow.id, step)
      return <SelectGroup key={i} label={title}>
        {fields.map(c => <SelectOption key={c.ref.field} value={JSON.stringify(c.ref)}>{title} · {c.ref.field}{c.previous ? ' · ' + t('flows.previous') : ''}</SelectOption>)}
      </SelectGroup>
    })}
  </Control>
}

function NumericValue({ value, change }: { value: FlowTest['value']; change: (value: FlowTest['value']) => void }) {
  const { t } = useTranslation()
  const [text, setText] = useState<string>()
  return <label className="block">{t('flows.value')}<Input type="number" step="any" value={text ?? value}
    onChange={e => {
      setText(e.target.value)
      change(Number.isFinite(e.target.valueAsNumber) ? e.target.valueAsNumber : '')
    }} onBlur={() => setText(undefined)} /></label>
}

export function Conditions({ flow, order, path, value, change }: {
  flow: Flow; order: number; path: string; value: FlowCond; change: (cond: FlowCond) => void
}) {
  const { t } = useTranslation()
  const options = candidates(flow, order, path === 'until' ? 'until' : 'when')
  const all = value.all
  return <fieldset className={group}>
    <legend>{t(path === 'until' ? 'flows.until' : 'flows.when')}</legend>
    {all.map((test, i) => {
      const field = path + '[' + i + ']'
      const source = options.find(c => matches(c, test.ref))
      const output = source?.output
      const ops = output?.type === 'number' ? operators : operators.slice(0, 2)
      function update(patch: Partial<FlowTest>) { change({ all: all.with(i, { ...test, ...patch }) }) }
      return <div key={i} className="space-y-2 border-b border-border pb-2">
        <RefPicker flow={flow} options={options} path={field + '.ref'} label={t('flows.reference')} value={test.ref}
          change={({ ref, output }) => update({ ref, op: 'eq', value: output.type === 'enum' ? output.values[0] ?? '' : 0 })} />
        <div className="grid grid-cols-2 gap-2">
          <Control path={field + '.op'} label={t('flows.operator')} value={test.op} onChange={s => update({ op: ops.find(o => o === s) ?? 'eq' })}>
            {!ops.some(o => o === test.op) && <SelectOption disabled value={test.op}>{test.op}</SelectOption>}
            {ops.map(o => <SelectOption key={o} value={o}>{t(`flows.op.${o}`)}</SelectOption>)}
          </Control>
          {output?.type === 'number' ? <NumericValue key={JSON.stringify(test.ref)} value={test.value} change={value => update({ value })} />
            : <Control path={field + '.value'} label={t('flows.value')} value={String(test.value)} onChange={value => update({ value })}>
              {(output?.type !== 'enum' || !output.values.includes(String(test.value))) && <SelectOption disabled value={String(test.value)}>{test.value || '—'}</SelectOption>}
              {output?.type === 'enum' && output.values.map((v, j) => <SelectOption value={v} key={j}>{source?.source.kind === 'check' && (v === 'pass' || v === 'fail') ? t(`flows.${v}`) : v}</SelectOption>)}
            </Control>}
        </div>
        <Problems path={field} />
        <Button size="sm" onClick={() => change({ all: all.filter((_, j) => j !== i) })}>{t('flows.removeComparison')}</Button>
      </div>
    })}
    <Button size="sm" disabled={all.length >= 4} onClick={() => change({ all: [...all, { ref: { step: '', field: '' }, op: 'eq', value: '' }] })}>
      {t(all.length ? 'flows.andMore' : 'flows.addComparison')}
    </Button>
    <p className="text-xs text-fg-muted">{t('flows.or')}</p>
    <Problems path={path} />
  </fieldset>
}
