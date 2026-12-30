import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { PageHeader } from '@/components/PageHeader'
import { SettingsShell } from '@/components/SettingsShell'
import { AgentTab } from '@/features/nodesettings/AgentTab'
import { DevicesTab } from '@/features/nodesettings/DevicesTab'
import { EnrollTab } from '@/features/nodesettings/EnrollTab'
import { IntegrationsTab } from '@/features/nodesettings/IntegrationsTab'
import { AboutTab } from '@/features/nodesettings/LimitsAndAbout'
import { LimitsTab } from '@/features/nodesettings/LimitsTab'
import { MirrorLinks } from '@/features/mirror/MirrorLinks'
import { TwinTab } from '@/features/nodesettings/TwinTab'
import { PreviewTab } from '@/features/nodesettings/PreviewTab'
import { WorkspaceTab } from '@/features/nodesettings/WorkspaceTab'
import { previewAvailable, usePreviewTemplate } from '@/features/preview/availability'
import { useCurrentNode, useNodeParam } from '@/lib/nav'
import { useIsWide } from '@/lib/useMediaQuery'
import type { SettingsTab } from '@/lib/settingsTabs'
import type { ReactNode } from 'react'

/**
 * 节点设置：和账号设置、管理共用一个外壳（`SettingsShell`，DESIGN.md「设置外壳」），左边一列导航，顺序和原来的标签一样。
 * 当前一节仍在 `?tab=` 里（链接、推送、toast 直达的地址不变）；宽屏上切换一节替换历史记录。
 * 手机上没有 `?tab=` 时是列表页，点进一节，顶栏的返回回到列表页。
 * `tab`：当前一节（来自 URL）；`review`：从 `enroll_requested` 推送点进来，「接入」一节自动弹出待批准请求的对话框。
 */
export function NodeSettingsPage({ tab, review, mirrorDevice }: { tab?: SettingsTab; review?: boolean; mirrorDevice?: string }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { nodeId, entry } = useCurrentNode()
  const nodeParam = useNodeParam(nodeId)
  const template = usePreviewTemplate()
  const wide = useIsWide()
  if (!nodeId || !entry) return null
  // 「预览」标签只在 hub 配了预览、节点也支持时才有（web.md § 13.1）；?tab=preview 落在没有这个标签的节点上就回到第一个标签
  const hasPreview = previewAvailable(template, entry.info)
  // 「Twin」标签只在节点支持 Twin 时才有；?tab=twin 落在不支持的节点上同样回到第一个标签
  const hasTwin = entry.info?.capabilities.twin === true
  const hasMirror = entry.info?.capabilities.mirror_target === true
  const hasIntegrations = entry.info?.capabilities.integrations === true
  const shown = (tab === 'mirror' && !hasMirror) || (tab === 'preview' && !hasPreview) || (tab === 'twin' && !hasTwin) || (tab === 'integrations' && !hasIntegrations) ? 'agent' : (tab ?? 'agent')
  const go = (tab: SettingsTab | undefined, replace = true) => void navigate({ to: '/n/$node/settings', params: { node: nodeParam }, search: { tab }, replace })
  const sections: { id: SettingsTab; label: string; content: () => ReactNode }[] = [
    { id: 'agent', label: t('nodeSettings.tabAgent'), content: () => <AgentTab nodeId={nodeId} /> },
    { id: 'devices', label: t('nodeSettings.tabDevices'), content: () => <DevicesTab key={nodeId} nodeId={nodeId} mirrorDevice={mirrorDevice} onClearMirrorDevice={() => go('devices')} /> },
    { id: 'enroll', label: t('nodeSettings.tabEnroll'), content: () => <EnrollTab nodeId={nodeId} autoReview={review} /> },
    { id: 'workspace', label: t('nodeSettings.tabWorkspace'), content: () => <WorkspaceTab nodeId={nodeId} /> },
    { id: 'limits', label: t('nodeSettings.tabLimits'), content: () => <LimitsTab nodeId={nodeId} /> },
    ...(hasTwin ? [{ id: 'twin' as const, label: t('nodeSettings.tabTwin'), content: () => <TwinTab nodeId={nodeId} /> }] : []),
    ...(hasMirror ? [{ id: 'mirror' as const, label: t('mirror.kind'), content: () => <MirrorLinks key={nodeId} node={entry} /> }] : []),
    ...(hasPreview ? [{ id: 'preview' as const, label: t('nodeSettings.tabPreview'), content: () => <PreviewTab nodeId={nodeId} /> }] : []),
    ...(hasIntegrations ? [{ id: 'integrations' as const, label: t('integrations.title'), content: () => <IntegrationsTab key={nodeId} nodeId={nodeId} /> }] : []),
    { id: 'about', label: t('nodeSettings.tabAbout'), content: () => <AboutTab nodeId={nodeId} /> },
  ]
  const current = sections.find((x) => x.id === shown) ?? sections[0]!
  const phoneList = !wide && tab === undefined
  const items = sections.map((x) => ({ id: x.id, label: x.label, testId: `tab-${x.id}`, to: { to: '/n/$node/settings', params: { node: nodeParam }, search: { tab: x.id } }, current: x.id === current.id }))
  return (
    <SettingsShell
      // 正文里有这一节的 <h1>（「Agent」……），顶栏的「节点设置」不再是标题；手机的列表页上没有别的标题，顶栏的就是
      header={<PageHeader heading={phoneList} crumbs={[{ label: entry.name, to: { to: '/n/$node', params: { node: nodeParam } } }, { label: t('node.settings') }]} onBack={!wide && !phoneList ? () => go(undefined, false) : undefined} />}
      label={t('node.settings')}
      groups={[{ items }]}
      testId="node-settings-nav"
      phoneList={phoneList}
      replace
    >
      <section aria-labelledby="node-settings-section" data-testid={`node-settings-${current.id}`}>
        <h1 id="node-settings-section" className="mb-4 text-xl font-semibold">
          {current.label}
        </h1>
        {current.content()}
      </section>
    </SettingsShell>
  )
}
