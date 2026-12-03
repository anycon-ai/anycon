// 复制给用户的命令：和 README 的「快速开始」一致，整块粘贴进终端也能一路跑到打印短码。
import { describe, expect, it } from 'vitest'
import { installCommands, type Platform } from './InstallCommands'

const HUB = 'https://hub.example.com'
const ALL: Platform[] = ['macos', 'linux', 'windows', 'other']

describe('installCommands', () => {
  it('initialises without questions, installs the service and ends with anycon pair on every platform', () => {
    for (const p of ALL) {
      const lines = installCommands(p, HUB, 'hint')
      // 交互式的提问会把粘贴进来的下一行读成回答
      expect(lines).toContain(`anycon init --hub ${HUB} --workspace ~/anycon --yes`)
      // 前台的 `anycon daemon` 会占住终端，后面的 `anycon pair` 就跑不到了
      expect(lines).toContain('anycon service install')
      expect(lines).not.toContain('anycon daemon')
      expect(lines.at(-1)).toBe('anycon pair')
    }
  })

  it('installs from the right place for each platform', () => {
    // macOS 和 Linux 都用安装脚本：只有它装的二进制能自更新
    for (const p of ['macos', 'linux'] as const) {
      const lines = installCommands(p, HUB, 'hint')
      expect(lines[0]).toContain('install.sh | sh')
      // 安装目录可能还不在 PATH 里，下一行要能找到 anycon
      expect(lines[1]).toBe('export PATH="$HOME/.local/bin:$PATH"')
      expect(lines.join('\n')).not.toContain('brew')
    }
    expect(installCommands('windows', HUB, 'hint')[0]).toContain('install.ps1 | iex')
    const other = installCommands('other', HUB, 'build from source')
    expect(other[0]).toBe('# build from source')
    expect(other[1]).toContain('cargo install')
  })
})
