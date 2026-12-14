/**
 * 远程检查（docs/spec/daemon.md § 30.22）在运行流程这一侧的公共部分：哪些节点能跑一条检查、执行节点的名字、
 * 拼给人复制的命令。节点给的名字和项目名一律按外来文字处理。
 */
import { useEffect, useState } from 'react'
import type { MirrorLink } from '@/protocol'
import { listMirrorLinks, useMirrorLinksTick } from '@/features/mirror/links'
import { cleanHintText } from '@/lib/hint'
import { useNodes } from '@/stores/nodes'

/** 一个能跑某条检查的地方：一条镜像连接的对端和它上面的一个项目。 */
export interface CheckPlace {
  node: string
  project: string
  online: boolean
}

export const placeKey = (place: Pick<CheckPlace, 'node' | 'project'>): string => JSON.stringify([place.node, place.project])

/** 对端最近一次的 `mirror.status` 里，范围列着这个名字、此刻也有定义的那些。 */
export function checkPlaces(links: readonly MirrorLink[], name: string): CheckPlace[] {
  return links.flatMap((link) => (link.status?.checks?.projects ?? [])
    .filter((entry) => entry.defined.includes(name))
    .map((entry) => ({ node: link.node_id, project: entry.project, online: link.online })))
}

/** 镜像连接里记的名字；没有时用浏览器认识的节点名，再没有就用节点 id 的前几位。 */
export function checkNodeName(links: readonly MirrorLink[], id: string): string {
  return cleanHintText(links.find((link) => link.node_id === id)?.name, 80)
    || cleanHintText(useNodes.getState().byId[id]?.name, 80)
    || id.slice(0, 12)
}

const NO_LINKS: MirrorLink[] = []

/** `node` 的镜像连接，`mirror.changed` 之后重读。`enabled` 为假时不请求，保留读过的；读失败当作没有。 */
export function useMirrorLinks(node: string, enabled: boolean): MirrorLink[] {
  const tick = useMirrorLinksTick((s) => s[node] ?? 0)
  const [read, setRead] = useState<{ node: string; links: MirrorLink[] }>()
  useEffect(() => {
    if (!enabled) return
    let live = true
    void listMirrorLinks(node).then(
      (links) => { if (live) setRead({ node, links }) },
      () => { if (live) setRead({ node, links: [] }) },
    )
    return () => { live = false }
  }, [node, enabled, tick])
  return read?.node === node ? read.links : NO_LINKS
}

/**
 * 命令里的一个参数。别的节点给的项目名可能带 shell 的元字符，用单引号括起来；带控制字符或双向控制符的没法安全地
 * 照抄，换成占位符让人自己填。
 */
export function shellArg(value: string, placeholder = '<value>'): string {
  if (/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value)) return placeholder
  return /^[\w@+=:,./-]+$/.test(value) ? value : `'${value.replaceAll("'", "'\\''")}'`
}
