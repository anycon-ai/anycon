import { CopyButton } from '@/ui/Misc'

/** 要人到某台机器上运行的命令：等宽显示，带复制按钮。 */
export function CopyCommand({ command }: { command: string }) {
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-1">
      <code className="min-w-0 rounded bg-bg-subtle px-1.5 py-1 font-mono text-xs text-fg [overflow-wrap:anywhere]">{command}</code>
      <CopyButton text={command} />
    </span>
  )
}
