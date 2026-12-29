import type { Ref } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useNodeParam } from '@/lib/nav'
import { Button } from '@/ui/Button'
import { BUILTIN_FLOW, flowName } from './labels'
import { syncLibrary, useLibrary } from './library/store'
import { Select, SelectGroup, SelectOption } from '@/ui/Select'

export function InvalidFlow({ node, id, name }: { node: string; id: string; name: string }) {
  const { t } = useTranslation()
  const param = useNodeParam(node)
  return <p role="alert" className="text-warning">
    <Link to="/flows/$node/$flow" params={{ node: param, flow: id }} className="underline">{flowName(t, id, name)}</Link> · {t('flows.invalidFlow')}
  </p>
}

export function FlowPicker({ node, routing, flowId, busy, change, ref, emptyLabel }: {
  node: string; routing: boolean; flowId: string; busy: boolean; change: (id: string) => void
  /** 只能开流程的地方（返工）：没选时的那一项写这句话，不给「单次会话」。 */
  emptyLabel?: string
  /** 下拉本身：别处改了选择之后把焦点放到它上面。 */
  ref?: Ref<HTMLButtonElement | HTMLSelectElement>
}) {
  const { t } = useTranslation()
  const { items, failed, online } = useLibrary(node, routing)
  // 「单次会话」在最上面，不进组；下面分「内置模板」「我的流程」两组。
  const groups = [[t('flows.template'), items?.filter(item => item.builtin)], [t('flows.mine'), items?.filter(item => !item.builtin)]] as const
  return <>
    <label className="block space-y-1 font-medium">
      {t('flows.choose')}
      <Select ref={ref} value={flowId} disabled={busy} onValueChange={change}>
        <SelectOption value="">{emptyLabel ?? t('flows.single')}</SelectOption>
        {routing ? <>
          {groups.map(([label, list]) => !!list?.length && <SelectGroup key={label} label={label}>
            {list.map(item => <SelectOption key={item.id} value={item.id} disabled={!!item.errors?.length}>
              {flowName(t, item.id, item.name)}{item.errors?.length ? ' · ' + t('flows.needsEdit') : ''}
            </SelectOption>)}
          </SelectGroup>)}
        </> : <SelectGroup label={t('flows.template')}><SelectOption value={BUILTIN_FLOW}>{t('flows.builtin.name')}</SelectOption></SelectGroup>}
      </Select>
    </label>
    {routing && failed && <p role="alert">{t('flows.loadFailed')} <Button disabled={!online} onClick={() => void syncLibrary(node)}>{t('todos.retry')}</Button></p>}
    {routing && items?.filter(item => item.errors?.length).map(item => <InvalidFlow key={item.id} node={node} id={item.id} name={item.name} />)}
  </>
}
