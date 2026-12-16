import { describe, expect, it } from 'vitest'
import { displayPath, displayUrl, sameDir } from './displayPath'

const WD = '/Users/ann/code/shop/.anycon/worktrees/fix-cart'

describe('displayPath', () => {
  it('drops the working directory prefix for paths inside it, keeping the file name separate', () => {
    expect(displayPath(`${WD}/src/api/orders.ts`, WD)).toEqual({ dir: 'src/api/', name: 'orders.ts', full: `${WD}/src/api/orders.ts` })
    expect(displayPath(`${WD}/README.md`, WD)).toEqual({ dir: '', name: 'README.md', full: `${WD}/README.md` })
    // 工作目录带末尾的 /，或者就是工作目录本身
    expect(displayPath(`${WD}/a.ts`, `${WD}/`).name).toBe('a.ts')
    expect(displayPath(WD, WD)).toEqual({ dir: '', name: '.', full: WD })
  })

  it('does not treat a sibling directory with the same prefix as inside', () => {
    expect(displayPath(`${WD}-old/a.ts`, WD)).toEqual({ dir: '~/code/shop/.anycon/worktrees/fix-cart-old/', name: 'a.ts', full: `${WD}-old/a.ts` })
  })

  it('keeps absolute paths outside the working directory, with the home directory as ~', () => {
    expect(displayPath('/Users/ann/Downloads/report.pdf', WD)).toEqual({ dir: '~/Downloads/', name: 'report.pdf', full: '/Users/ann/Downloads/report.pdf' })
    expect(displayPath('/home/bob/.config/x.toml', WD).dir).toBe('~/.config/')
    expect(displayPath('/root/.bashrc', WD).dir).toBe('~/')
    expect(displayPath('/etc/hosts', WD)).toEqual({ dir: '/etc/', name: 'hosts', full: '/etc/hosts' })
    expect(displayPath('/Users/ann', WD)).toEqual({ dir: '', name: '~', full: '/Users/ann' })
  })

  it('matches /private/var and /var as the same place (macOS links)', () => {
    const wd = '/var/folders/sz/T/e2e/workspace/billing'
    expect(displayPath('/private/var/folders/sz/T/e2e/workspace/billing/src/a.rs', wd)).toEqual({ dir: 'src/', name: 'a.rs', full: '/private/var/folders/sz/T/e2e/workspace/billing/src/a.rs' })
    expect(displayPath('/var/folders/sz/T/e2e/workspace/billing/b.rs', `/private${wd}`).name).toBe('b.rs')
  })

  it('without a working directory: only the home directory is shortened; relative paths stay as given', () => {
    expect(displayPath(`${WD}/src/a.ts`, undefined).dir).toBe('~/code/shop/.anycon/worktrees/fix-cart/src/')
    expect(displayPath('/opt/data/x.csv', null)).toEqual({ dir: '/opt/data/', name: 'x.csv', full: '/opt/data/x.csv' })
    expect(displayPath('src/lib.rs', WD)).toEqual({ dir: 'src/', name: 'lib.rs', full: 'src/lib.rs' })
  })
})

describe('sameDir / displayUrl', () => {
  it('compares directories ignoring a trailing slash and the /private alias', () => {
    expect(sameDir(`${WD}/`, WD)).toBe(true)
    expect(sameDir('/private/var/x', '/var/x')).toBe(true)
    expect(sameDir('/var/x', '/var/y')).toBe(false)
    expect(sameDir('/var/x', undefined)).toBe(false)
  })

  it('drops the scheme of a URL', () => {
    expect(displayUrl('https://docs.rs/tokio/latest')).toBe('docs.rs/tokio/latest')
    expect(displayUrl('docs.rs')).toBe('docs.rs')
  })
})
