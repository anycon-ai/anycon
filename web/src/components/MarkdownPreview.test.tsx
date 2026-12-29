import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { MarkdownPreview } from './MarkdownPreview'

const preview = (text: string, suffix?: string, max = 200): string => render(<MarkdownPreview text={text} max={max} suffix={suffix} />).container.textContent!

describe('MarkdownPreview', () => {
  it.each([
    ['`POST /upload` 已经加上限流：**每个用户每分钟 10 次**', 'POST /upload 已经加上限流：每个用户每分钟 10 次'],
    ['*a* _b_ __c__ ~~d~~', 'a b c d'],
    ['See [the docs](https://example.com/x) and ![a chart](c.png).', 'See the docs and a chart.'],
    ['## Summary\n\nDone.', 'Summary'],
    ['- **first** item\n- second', 'first item'],
    ['1. [x] shipped', 'shipped'],
    ['> quoted\n> more', 'quoted'],
    ['```sh\n\ncargo test\n```', 'cargo test'],
    ['---\n\n  spaced \t  out\nnext line', 'spaced out'],
    ['| a | b |\n|---|---|\n| 1 | 2 |', 'a b'],
    ['::git-stage{cwd="/x"}\n\nStaged.', 'Staged.'],
  ])('drops the markup: %j', (source, plain) => {
    expect(preview(source)).toBe(plain)
  })

  it.each([
    'rename snake_case_name to other_name_here',
    '2 * 3 * 4 = 24',
    'a lone * stays',
    'see https://example.com/a_b_c/_d_',
    'returns Vec<String> now',
    'C# and #123 and a > b',
  ])('keeps real text: %j', (source) => {
    expect(preview(source)).toBe(source)
  })

  it('renders no elements, appends the suffix and truncates', () => {
    const { container } = render(<MarkdownPreview text="**bold** [link](https://e.com)" max={200} suffix="1 file" />)
    expect(container.innerHTML).toBe('bold link · 1 file')
    expect(preview('---', '1 file')).toBe('1 file')
    expect(preview('abcdefgh', undefined, 4)).toMatch(/^abc.{0,2}…$/)
  })
})
