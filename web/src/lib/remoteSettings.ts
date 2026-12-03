import type { NodeInfo } from '@/protocol'

/**
 * 节点的 daemon 能不能在 Web UI 里改节点设置（放宽安全相关的项要节点口令、管理判断后端和预览端口）。
 * 主人确认的标志 `owner_confirm` 只在 `node.get_config` 的结果里，`node.info` 没有；这些能力和它在同一个版本里一起出现，
 * 所以用 `judge_backends` / `preview_ports_admin` 判断。旧 daemon 两者都没有：这些设置只能在节点机器上改。
 */
export const remoteSettings = (info: NodeInfo | null | undefined): boolean => info?.capabilities.judge_backends === true || info?.capabilities.preview_ports_admin === true

/** 文案键的后缀：支持在 Web UI 里改设置的节点用 `Managed` 版本的文案，旧节点用原来的（指向配置文件的）文案。 */
export const managedSuffix = (info: NodeInfo | null | undefined): '' | 'Managed' => (remoteSettings(info) ? 'Managed' : '')
