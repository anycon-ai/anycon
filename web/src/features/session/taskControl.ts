// 单独停一个后台任务、读后台 shell 的输出（`session.task_stop` / `session.task_output`，docs/spec/web.md § 4.6）。
import type { SessionTaskOutputResult } from '@/protocol'
import { rpc } from '@/transport/instance'

export async function stopTask(nodeId: string, sessionId: string, taskId: string): Promise<void> {
  await rpc().request(nodeId, 'session.task_stop', { session_id: sessionId, task_id: taskId })
}

export async function readTaskOutput(nodeId: string, sessionId: string, taskId: string): Promise<SessionTaskOutputResult> {
  return rpc().request(nodeId, 'session.task_output', { session_id: sessionId, task_id: taskId })
}

// 终端的转义序列：CSI（颜色、光标）、OSC（标题、链接，以 BEL 或 ST 结束）、选字符集、其余两个字符的
// eslint-disable-next-line no-control-regex
const ESCAPES = /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007\u001b]*(?:\u0007|\u001b\\)?|[()*+][0-9A-Za-z]|[ -/]*[0-~])/g
// 换行和制表符以外的控制字符
// eslint-disable-next-line no-control-regex
const CONTROLS = /[\u0000-\u0008\u000b-\u001f\u007f]/g

/**
 * 命令的原始输出变成能直接显示的文字：去掉转义序列；一行里用回车重写过的（进度条）只留最后写的那一次。
 * 只当纯文本显示，不还原颜色。
 */
export function plainOutput(raw: string): string {
  return raw
    .replace(ESCAPES, '')
    .replace(/\r+\n/g, '\n')
    .split('\n')
    .map((line) => (line.includes('\r') ? (line.split('\r').findLast((part) => part !== '') ?? '') : line).replace(CONTROLS, ''))
    .join('\n')
}
