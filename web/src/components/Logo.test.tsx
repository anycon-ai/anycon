import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import favicon from '../../public/favicon.svg?raw'
import logo from '../../public/logo.svg?raw'
import logoPlus from '../../public/logo-plus.svg?raw'
import { AnyconMark, Logo, MARK_D, PLUS_MARK_D, PlusMark } from './Logo'

// 主标的设计稿原件在 public/（logo.svg 彩色、favicon.svg 单色）；Logo 组件内联的是同一条外形路径。
// 这个测试保证两边不会悄悄分叉——换了设计稿要同步 Logo.tsx，并重跑 scripts/icons.mjs 出 PNG。
describe('Logo', () => {
  it('inlines the same mark outline as public/logo.svg and public/favicon.svg', () => {
    const { container } = render(<Logo withWord={false} />)
    const clip = container.querySelector('clipPath path')
    expect(clip?.getAttribute('d')).toBe(MARK_D)
    expect(logo).toContain(`d="${MARK_D}"`)
    expect(favicon).toContain(`d="${MARK_D}"`)
  })

  it('gives each instance its own gradient ids', () => {
    const { container } = render(
      <>
        <Logo withWord={false} />
        <Logo withWord={false} />
      </>,
    )
    const ids = [...container.querySelectorAll('linearGradient, clipPath')].map((el) => el.id)
    expect(new Set(ids).size).toBe(ids.length)
    const g = container.querySelector('g')
    expect(ids).toContain(g?.getAttribute('clip-path')?.slice(5, -1))
  })

  it('shows the wordmark by default and hides it on request', () => {
    expect(render(<Logo />).container.textContent).toBe('Anycon')
    expect(render(<Logo withWord={false} />).container.textContent).toBe('')
  })
})

describe('AnyconMark', () => {
  it('uses the brand outline in the surrounding text color', () => {
    const { container } = render(<AnyconMark />)
    const path = container.querySelector('path')
    expect(path).toHaveAttribute('d', MARK_D)
    expect(path).toHaveAttribute('fill', 'currentColor')
    expect(path).toHaveAttribute('fill-rule', 'evenodd')
    expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
  })
})

describe('PlusMark', () => {
  it('inlines the same A+ outline as public/logo-plus.svg', () => {
    const { container } = render(<PlusMark />)
    expect(container.querySelector('path')?.getAttribute('d')).toBe(PLUS_MARK_D)
    // 设计稿里路径分两行写，比较前把空白压成一个空格
    const source = /\sd="([^"]+)"/.exec(logoPlus)?.[1]?.replace(/\s+/g, ' ')
    expect(source).toBe(PLUS_MARK_D)
  })
})
