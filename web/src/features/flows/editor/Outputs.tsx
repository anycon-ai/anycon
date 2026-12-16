import { useTranslation } from 'react-i18next'
import type { FlowOutput } from '@/protocol'
import { Button } from '@/ui/Button'
import { identifier } from '../model/outline'
import { Control, Count, group, Identifier, Problems } from './Fields'
import { SelectOption } from '@/ui/Select'

export function Values({ values, change, fields = false }: { values: string[]; change: (v: string[]) => void; fields?: boolean }) {
  const { t } = useTranslation()
  return <div className="space-y-2">
    {values.map((v, i) => <div className="flex items-end gap-2" key={i}>
      <Control label={t(fields ? 'flows.listField' : 'flows.value') + ' ' + (i + 1)} value={v}
        error={!/^[a-z0-9_]{1,32}$/.test(v) || values.indexOf(v) !== i ? t('flows.issue.id') : undefined}
        onChange={text => change(values.with(i, text))} />
      <Button size="sm" onClick={() => change(values.filter((_, j) => j !== i))}>{t('flows.remove')}</Button>
    </div>)}
    <Button size="sm" disabled={values.length >= (fields ? 6 : 8)} onClick={() => change([...values, ''])}>{t(fields ? 'flows.addField' : 'flows.addValue')}</Button>
  </div>
}

function initial(type: string): FlowOutput {
  switch (type) {
    case 'number': return { type }
    case 'enum': return { type, values: ['yes', 'no'] }
    case 'list': return { type, max_items: 10, fields: ['title'] }
    default: return { type: 'text' }
  }
}

export function Outputs({ outputs = {}, change }: { outputs?: Record<string, FlowOutput>; change: (outputs: Record<string, FlowOutput>) => void }) {
  const { t } = useTranslation()
  const entries = Object.entries(outputs)
  const names = Object.keys(outputs)
  return <fieldset className="space-y-2">
    <legend>{t('flows.outputs')}</legend>
    {entries.map(([name, output], i) => {
      const path = 'outputs.' + (/^[a-z0-9_]{1,32}$/.test(name) ? name : '?')
      const update = (next: FlowOutput) => change({ ...outputs, [name]: next })
      return <div key={i} className={group}>
        <Identifier value={name} taken={names} label={t('flows.outputName')} path={path} change={id => change(Object.fromEntries(entries.with(i, [id, output])))} />
        <Control label={t('flows.outputType')} path={path + '.type'} value={output.type} onChange={type => update(initial(type))}>
          {['enum', 'number', 'text', 'list'].map(type => <SelectOption key={type} value={type}>{t(`flows.type.${type}`)}</SelectOption>)}
        </Control>
        {output.type === 'enum' && <><Values values={output.values} change={values => update({ ...output, values })} /><Problems path={path + '.values'} /></>}
        {output.type === 'text' && <Count label={t('flows.maxBytes')} path={path + '.max_bytes'} value={output.max_bytes ?? 4096} max={16384} change={max_bytes => update({ ...output, max_bytes })} />}
        {output.type === 'list' && <>
          <Count label={t('flows.maxItems')} path={path + '.max_items'} value={output.max_items} max={50} change={max_items => update({ ...output, max_items })} />
          <Values fields values={output.fields} change={fields => update({ ...output, fields })} />
          <Problems path={path + '.fields'} />
        </>}
        <Button size="sm" onClick={() => change(Object.fromEntries(entries.filter((_, j) => j !== i)))}>{t('flows.removeOutput')}</Button>
      </div>
    })}
    <Button size="sm" disabled={entries.length >= 8} onClick={() => change({ ...outputs, [identifier('', 'field', names)]: { type: 'text' } })}>{t('flows.addOutput')}</Button>
    <Problems path="outputs" />
  </fieldset>
}
