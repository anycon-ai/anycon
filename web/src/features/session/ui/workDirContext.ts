// 会话的工作目录（绝对路径）：工具行和审批卡片按它把路径显示成相对的（web/DESIGN.md「工具行」）。
// 会话页给；不在会话页里（待处理页的卡片）或还不知道时是 undefined，路径原样显示（只把家目录缩成 `~`）。
import { createContext, useContext } from 'react'

export const WorkDirContext = createContext<string | undefined>(undefined)

export function useWorkDir(): string | undefined {
  return useContext(WorkDirContext)
}
