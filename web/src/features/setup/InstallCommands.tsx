// 在跑 agent 的那台机器上要执行的命令：安装 → 初始化 → 注册成服务 → 发起配对。`/setup` 向导和零节点首页共用。
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { detectOS } from '@/lib/device'
import { CopyButton, Segmented } from '@/ui/Misc'

export type Platform = 'macos' | 'linux' | 'windows' | 'other'

export function guessPlatform(): Platform {
  const os = detectOS()
  if (os === 'macOS') return 'macos'
  if (os === 'Linux') return 'linux'
  if (os === 'Windows') return 'windows'
  return 'macos'
}

/**
 * 每个平台的命令，和 README 的「快速开始」一致：macOS 和 Linux 走发布页的安装脚本，Windows 走 PowerShell 安装脚本，
 * 其余平台从源码构建。macOS / Linux 不用 Homebrew：只有安装脚本装的独立二进制能自更新（ADR-70）。
 * 安装脚本装到 `~/.local/bin`，新机器上它常常不在当前 shell 的 PATH 里，所以紧跟一行 `export`，整块粘贴时下一行才找得到 `anycon`。
 * 之后三条：
 * - `anycon init … --yes`：不问问题。整块粘贴进终端时，交互式的提问会把下一行命令读成回答（节点名）
 * - `anycon service install`：注册成服务并马上启动；`anycon daemon` 会占住前台，后面的命令就跑不到了
 * - `anycon pair`：最后一条，打印短码后等配对完成，终端就停在要输入的短码上
 * `#` 开头的是说明，不复制。
 */
export function installCommands(platform: Platform, hub: string, sourceHint: string): string[] {
  const setup = [`anycon init --hub ${hub} --workspace ~/anycon --yes`, 'anycon service install', 'anycon pair']
  const script = [
    'curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh | sh',
    'export PATH="$HOME/.local/bin:$PATH"',
  ]
  const install: Record<Platform, string[]> = {
    macos: script,
    linux: script,
    windows: ['irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 | iex'],
    other: [`# ${sourceHint}`, 'cargo install --git https://github.com/anycon-ai/anycon anycon-cli --locked'],
  }
  return [...install[platform], ...setup]
}

/** 平台切换 + 命令块 + 复制按钮。 */
export function InstallCommands() {
  const { t } = useTranslation()
  const [platform, setPlatform] = useState<Platform>(guessPlatform)
  const hub = useMemo(() => location.origin, [])
  const lines = installCommands(platform, hub, t('setup.installSourceHint'))
  return (
    <div className="space-y-3">
      <Segmented
        ariaLabel={t('setup.platform')}
        value={platform}
        onChange={setPlatform}
        options={[
          { value: 'macos', label: 'macOS' },
          { value: 'linux', label: 'Linux' },
          { value: 'windows', label: 'Windows' },
          { value: 'other', label: t('setup.otherPlatform') },
        ]}
      />
      <div className="rounded-md bg-bg-muted p-3">
        <pre className="overflow-x-auto font-mono text-[0.8125rem] leading-relaxed" data-testid="setup-commands">
          {lines.join('\n')}
        </pre>
        <div className="mt-2 flex justify-end">
          <CopyButton text={lines.filter((l) => !l.startsWith('#')).join('\n')} label={t('setup.copyCommands')} />
        </div>
      </div>
    </div>
  )
}
