import { mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { releaseVersion, workspaceVersion } from './release-version'

describe('release version', () => {
  it('reads the version of the [workspace.package] section only', () => {
    const toml = [
      '[workspace]',
      'members = ["crates/*"]',
      '',
      '[workspace.package]',
      'edition = "2021"',
      'version = "0.4.3"',
      '',
      '[workspace.dependencies]',
      'serde = { version = "1" }',
    ].join('\n')
    expect(workspaceVersion(toml)).toBe('0.4.3')
    // 别的节里的 version 不算
    expect(workspaceVersion('[package]\nversion = "9.9.9"\n[workspace.dependencies]\nversion = "1"')).toBeUndefined()
    expect(workspaceVersion('[workspace.package]\r\nversion = "1.2.3-rc.1"\r\n')).toBe('1.2.3-rc.1')
  })

  it('matches the root Cargo.toml and fails loudly when it cannot be read', () => {
    expect(releaseVersion()).toMatch(/^\d+\.\d+\.\d+/)
    const dir = mkdtempSync(join(tmpdir(), 'anycon-version-'))
    const empty = join(dir, 'Cargo.toml')
    writeFileSync(empty, '[workspace]\n')
    expect(() => releaseVersion(empty)).toThrow(/workspace\.package/)
    expect(() => releaseVersion(join(dir, 'missing.toml'))).toThrow()
  })
})
