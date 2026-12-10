import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { PageHeader } from '@/components/PageHeader'
import { AgentTab } from '@/features/nodesettings/AgentTab'
import { DevicesTab } from '@/features/nodesettings/DevicesTab'
import { EnrollTab } from '@/features/nodesettings/EnrollTab'
import { AboutTab } from '@/features/nodesettings/LimitsAndAbout'
import { LimitsTab } from '@/features/nodesettings/LimitsTab'
import { MirrorLinks } from '@/features/mirror/MirrorLinks'
import { TwinTab } from '@/features/nodesettings/TwinTab'
import { PreviewTab } from '@/features/nodesettings/PreviewTab'
import { WorkspaceTab } from '@/features/nodesettings/WorkspaceTab'
import { previewAvailable, usePreviewTemplate } from '@/features/preview/availability'
import { useCurrentNode, useNodeParam } from '@/lib/nav'
import { parseSettingsTab, type SettingsTab } from '@/lib/settingsTabs'
import { Tabs } from '@/ui/Misc'

/** `tab`：当前标签（来自 URL）；`review`：从 `enroll_requested` 推送点进来，「接入」标签自动弹出待批准请求的对话框。 */
export function NodeSettingsPage({ tab, review, mirrorDevice }: { tab?: SettingsTab; review?: boolean; mirrorDevice?: string }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { nodeId, entry } = useCurrentNode()
  const nodeParam = useNodeParam(nodeId)
  const template = usePreviewTemplate()
  if (!nodeId || !entry) return null
  // 「预览」标签只在 hub 配了预览、节点也支持时才有（web.md § 13.1）；?tab=preview 落在没有这个标签的节点上就回到第一个标签
  const hasPreview = previewAvailable(template, entry.info)
  // 「Twin」标签只在节点支持 Twin 时才有；?tab=twin 落在不支持的节点上同样回到第一个标签
  const hasTwin = entry.info?.capabilities.twin === true
  const hasMirror = entry.info?.capabilities.mirror_target === true
  const shown = (tab === 'mirror' && !hasMirror) || (tab === 'preview' && !hasPreview) || (tab === 'twin' && !hasTwin) ? 'agent' : (tab ?? 'agent')
  return (
    <>
      <PageHeader heading={false} crumbs={[{ label: entry.name, to: { to: '/n/$node', params: { node: nodeParam } } }, { label: t('node.settings') }]} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-3xl p-4 md:p-6">
          <h1 className="mb-4 text-xl font-semibold">{t('node.settings')}</h1>
          <Tabs
            value={shown}
            onValueChange={(v) => void navigate({ to: '/n/$node/settings', params: { node: nodeParam }, search: { tab: parseSettingsTab(v) }, replace: true })}
            items={[
              { value: 'agent', label: t('nodeSettings.tabAgent'), testId: 'tab-agent', content: <AgentTab nodeId={nodeId} /> },
              { value: 'devices', label: t('nodeSettings.tabDevices'), testId: 'tab-devices', content: <DevicesTab key={nodeId} nodeId={nodeId} mirrorDevice={mirrorDevice} onClearMirrorDevice={() => void navigate({ to: '/n/$node/settings', params: { node: nodeParam }, search: { tab: 'devices' }, replace: true })} /> },
              { value: 'enroll', label: t('nodeSettings.tabEnroll'), testId: 'tab-enroll', content: <EnrollTab nodeId={nodeId} autoReview={review} /> },
              { value: 'workspace', label: t('nodeSettings.tabWorkspace'), testId: 'tab-workspace', content: <WorkspaceTab nodeId={nodeId} /> },
              { value: 'limits', label: t('nodeSettings.tabLimits'), testId: 'tab-limits', content: <LimitsTab nodeId={nodeId} /> },
              ...(hasTwin ? [{ value: 'twin', label: t('nodeSettings.tabTwin'), testId: 'tab-twin', content: <TwinTab nodeId={nodeId} /> }] : []),
              ...(hasMirror ? [{ value: 'mirror', label: t('mirror.kind'), testId: 'tab-mirror', content: <MirrorLinks key={nodeId} node={entry} /> }] : []),
              ...(hasPreview ? [{ value: 'preview', label: t('nodeSettings.tabPreview'), testId: 'tab-preview', content: <PreviewTab nodeId={nodeId} /> }] : []),
              { value: 'about', label: t('nodeSettings.tabAbout'), testId: 'tab-about', content: <AboutTab nodeId={nodeId} /> },
            ]}
          />
        </div>
      </div>
    </>
  )
}
