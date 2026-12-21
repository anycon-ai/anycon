// index.css 里几条容易被改回去的全局规则（说明见 web/DESIGN.md）。测试配置关掉了 CSS，这里直接读文件。
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const css = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), 'index.css'), 'utf8')

describe('index.css', () => {
  it('never pins the root font size in px: the default step keeps the browser default, the others are percentages of it', () => {
    expect(css).not.toMatch(/(?:^|\n)\s*(?:html|:root)\s*\{[^}]*font-size:\s*[\d.]+px/)
    expect(css).toMatch(/html\[data-font='sm'\]\s*\{\s*font-size:\s*87\.5%/)
    expect(css).toMatch(/html\[data-font='lg'\]\s*\{\s*font-size:\s*112\.5%/)
  })

  it('safe-area padding is a layered utility; the -N form keeps the base padding on devices without a notch', () => {
    // 不在层里的 .pb-safe 会压过 py-* 这类工具类，没有刘海时底边距变成 0
    expect(css).not.toMatch(/(?:^|\n)\.p[bt]-safe\s*\{/)
    expect(css).toMatch(/@utility pb-safe-\*\s*\{\s*padding-bottom:\s*max\(calc\(var\(--spacing\) \* --value\(number\)\), env\(safe-area-inset-bottom/)
    expect(css).toMatch(/@utility pt-safe-\*\s*\{\s*padding-top:\s*max\(calc\(var\(--spacing\) \* --value\(number\)\), env\(safe-area-inset-top/)
  })

  it('reduced motion slows the spinner instead of stopping it, and drops movement transitions', () => {
    const reduced = css.slice(css.indexOf('@media (prefers-reduced-motion: reduce)'))
    expect(reduced).toMatch(/\.animate-spin\s*\{\s*animation-duration:\s*6s/)
    expect(reduced).not.toMatch(/\.animate-spin[^{]*\{\s*animation:\s*none/)
    expect(reduced).toMatch(/transition-property:\s*color, background-color/)
  })

  it('more contrast lifts fg-subtle to the fg-muted values', () => {
    const palettes = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), 'themes/palettes.css'), 'utf8')
    expect(palettes).toMatch(/@media \(prefers-contrast: more\)\s*\{\s*:where\(:root, \[data-palette\]\)\s*\{\s*--fg-subtle:\s*var\(--fg-muted\)/)
  })

  it('keeps the shell inside the visual viewport while the soft keyboard is open', () => {
    expect(css).toMatch(/:root\[data-keyboard\] \.h-screen-dvh\s*\{[^}]*position:\s*absolute;[^}]*top:\s*var\(--vv-top[^}]*height:\s*var\(--vv-height[^}]*overflow:\s*clip;/)
    expect(css).toMatch(/@custom-variant keyboard \(&:where\(\[data-keyboard\] \*\)\);/)
  })
})
