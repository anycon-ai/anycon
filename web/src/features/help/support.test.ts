// 写给运营者的 mailto（ADR-67 第 6 条）：只用像样的支持邮箱；主题带账号 id；正文先留一行给用户，下面是账号 id 和两边的版本。
import { describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { detailLines, ISSUES_URL, supportEmailOf, supportMailto } from './support'

const t = i18n.getFixedT('en')

describe('supportEmailOf', () => {
  it('takes a configured address, trimmed', () => {
    expect(supportEmailOf({ support_email: ' contact@anycon.ai ' })).toBe('contact@anycon.ai')
  })

  it('no address, or one that would break a mailto: link, counts as not configured', () => {
    expect(supportEmailOf(undefined)).toBeNull()
    expect(supportEmailOf({})).toBeNull()
    expect(supportEmailOf({ support_email: '' })).toBeNull()
    expect(supportEmailOf({ support_email: 'not an email' })).toBeNull()
    expect(supportEmailOf({ support_email: 'a@b.example?cc=x@evil.example' })).toBeNull()
    expect(supportEmailOf({ support_email: 'a#b@c.example' })).toBeNull()
  })
})

describe('supportMailto', () => {
  const decode = (href: string, name: string): string => decodeURIComponent(new RegExp(`[?&]${name}=([^&]*)`).exec(href)![1]!)

  it('fills the subject with the topic and the account id, and the body with the details', () => {
    const href = supportMailto('help@hub.example', t, 'quota', { accountId: 'acct-1', hubVersion: '0.4.3', webVersion: '0.1.0' })
    expect(href.startsWith('mailto:help@hub.example?subject=')).toBe(true)
    expect(decode(href, 'subject')).toBe('Anycon: quota request (acct-1)')
    expect(decode(href, 'body')).toBe(['Describe your question or request here.', '', '', '--', 'Account ID: acct-1', 'Hub version: 0.4.3', 'Web UI version: 0.1.0'].join('\r\n'))
    // RFC 6068：空格是 %20，不是 +
    expect(href).not.toContain('+')
    expect(href).toContain('%20')
  })

  it('without an account id (signed out) and before the config arrives, those lines are left out', () => {
    const href = supportMailto('help@hub.example', t, 'suspended', { webVersion: '0.1.0' })
    expect(decode(href, 'subject')).toBe('Anycon: suspended account')
    expect(decode(href, 'body')).not.toContain('Account ID')
    expect(decode(href, 'body')).not.toContain('Hub version')
    expect(decode(href, 'body')).toContain('Web UI version: 0.1.0')
  })

  it('the subject follows the language', () => {
    const zh = i18n.getFixedT('zh')
    expect(decode(supportMailto('h@x.example', zh, 'general', { accountId: 'a', webVersion: '1' }), 'subject')).toBe('Anycon：账号问题（a）')
    expect(detailLines(zh, { accountId: 'a', hubVersion: '2', webVersion: '1' })).toEqual(['账号 ID: a', 'hub 版本: 2', '网页版本: 1'])
  })
})

it('bug reports go to the project’s GitHub issues', () => {
  expect(ISSUES_URL).toBe('https://github.com/anycon-ai/anycon/issues')
})
