// 会话页给工具调用行的「看 agent 读过的文件」（`session.read_file`，docs/spec/web.md § 4.6「读文件的图片」）。只有 context：
// 节点支持时会话页给出节点和会话，别处（没有会话页、旧 daemon）是 undefined，工具行不显示按钮。
import { createContext, useContext } from 'react'

export interface ToolFiles {
  nodeId: string
  sessionId: string
}

export const ToolFilesContext = createContext<ToolFiles | undefined>(undefined)

export function useToolFiles(): ToolFiles | undefined {
  return useContext(ToolFilesContext)
}
