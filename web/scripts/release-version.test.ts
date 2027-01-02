import { mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { packageVersion, releaseVersion } from './release-version'

describe('release version', () => {
  it('reads the version of the [package] section only', () => {
    const toml = [
      '[workspace]',
      'members = ["crates/*"]',
      '',
      '[package]',
      'edition = "2021"',
      'version = "0.4.3"',
      '',
      '[workspace.dependencies]',
      'serde = { version = "1" }',
    ].join('\n')
    expect(packageVersion(toml)).toBe('0.4.3')
    // 别的节里的 version 不算
    expect(
      packageVersion('[workspace.package]\nversion = "9.9.9"\n[workspace.dependencies]\nversion = "1"'),
    ).toBeUndefined()
    expect(packageVersion('[package]\nversion.workspace = true')).toBeUndefined()
    expect(packageVersion('[package]\r\nversion = "1.2.3-rc.1"\r\n')).toBe('1.2.3-rc.1')
  })

  it('matches the hub Cargo.toml and fails loudly when it cannot be read', () => {
    // hub 按年、月和当月发布序号编号，检查真实版本的格式也能防止 hub 改回跟随 workspace。
    expect(releaseVersion()).toMatch(/^[1-9]\d{3}\.([1-9]|1[0-2])\.(0|[1-9]\d*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$/)
    const dir = mkdtempSync(join(tmpdir(), 'anycon-version-'))
    const empty = join(dir, 'Cargo.toml')
    writeFileSync(empty, '[workspace]\n')
    expect(() => releaseVersion(empty)).toThrow(/\[package\] version/)
    const missing = join(dir, 'missing.toml')
    expect(() => releaseVersion(missing)).toThrow(`[package] version from ${missing}`)
  })
})
