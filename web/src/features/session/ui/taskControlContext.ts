// 会话页给后台任务的「停止」和「输出」（docs/spec/web.md § 4.6 的 `task`）。只有 context：agent 支持（`capabilities.task_control`）、
// 节点在线、agent 进程还在时会话页给出节点和会话；别处（没有会话页、旧 daemon、别的 agent）是 undefined，任务上不显示按钮。
import { createContext, useContext } from 'react'

export interface TaskControl {
  nodeId: string
  sessionId: string
}

export const TaskControlContext = createContext<TaskControl | undefined>(undefined)

export function useTaskControl(): TaskControl | undefined {
  return useContext(TaskControlContext)
}
