// 会话顶栏的「⋯」菜单：提炼入口与当前调用的结果提示；离开页面时解除订阅，不留下等待提示。
// 手机上顶栏放不下的会话操作（视图切换、完成后提醒、会话信息）由会话页作为 `children` 放在提炼前面。
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Link } from '@tanstack/react-router'
import { Ellipsis } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useNodeParam } from '@/lib/nav'
import { unreachableText } from '@/lib/unreachable'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from '@/ui/Menu'
import { Spinner } from '@/ui/Misc'
import { extractRejectedText, extractResultText, startExtract, type ExtractState } from '../extract'

/** `children`：排在提炼前面的菜单项；有它时节点不支持提炼也显示菜单。 */
export function ExtractMenu({ nodeId, sessionId, children }: { nodeId: string; sessionId: string; children?: ReactNode }) {
  const { t } = useTranslation()
  const node = useNodes((s) => s.byId[nodeId])
  const nodeParam = useNodeParam(nodeId)
  const [state, setState] = useState<ExtractState | null>(null)
  const stop = useRef<(() => void) | null>(null)
  useEffect(() => () => { stop.current?.() }, [nodeId, sessionId])
  const supported = !!node?.info?.capabilities.rule_extract
  if (!supported && !children) return null
  const configured = !!node?.info?.judge?.extract
  const managed = node?.info?.capabilities.judge_backends === true
  const offline = node?.conn !== 'ready'
  const running = state?.kind === 'running'
  const hint = !configured ? t(managed ? 'rules.extract.not_configuredManaged' : 'rules.extract.not_configured') : offline ? unreachableText(t, node?.conn, 'rules.extract.offline') : undefined
  const message = state?.kind === 'done' ? extractResultText(state.run, t) : state?.kind === 'error' ? extractRejectedText(state.error, t, managed) : state ? t(`rules.extract.${state.kind}`) : ''
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon-bar" aria-label={t('rules.extract.more')} data-testid="session-more"><Ellipsis className="size-4" /></Button>
        </MenuTrigger>
        <MenuContent align="end">
          {children}
          {children && supported ? <MenuSeparator /> : null}
          {supported ? (<>
          <MenuItem testId="rule-extract" disabled={!configured || offline || running} hint={hint} onSelect={() => {
            stop.current?.()
            stop.current = startExtract(nodeId, sessionId, setState)
          }}>{t('rules.extract.action')}</MenuItem>
          {!configured && managed ? <Link to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'twin' }} className="block px-2.5 py-2 text-xs text-accent-text hover:underline" data-testid="rule-extract-setup">{t('rules.extract.setup')}</Link> : null}
          {!configured && !managed ? <a className="block px-2.5 py-2 text-xs text-accent-text hover:underline" href="https://github.com/anycon-ai/anycon/blob/main/docs/spec/daemon.md#25-判断后端" target="_blank" rel="noopener noreferrer">{t('rules.extract.docs')}</a> : null}
          </>) : null}
        </MenuContent>
      </Menu>
      {state ? (
        <div role="status" data-testid="extract-status" className="fixed right-4 bottom-20 z-40 max-w-sm rounded-lg border border-border bg-surface p-3 text-sm shadow-pop">
          <div className="flex items-center gap-2">{running ? <Spinner /> : null}<span>{message}</span></div>
          {state.kind === 'done' && state.run.status === 'done' && state.run.added.length > 0 ? <Link to="/rules" search={{ tab: 'pending' }} className="mt-2 block text-accent-text hover:underline">{t('rules.extract.view')}</Link> : null}
          <Button size="sm" variant="ghost" onClick={() => { stop.current?.(); setState(null) }}>{t('common.close')}</Button>
        </div>
      ) : null}
    </>
  )
}
