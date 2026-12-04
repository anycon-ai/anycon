// 流式分段渲染：每个前缀上，分段渲染出来的 HTML 必须和同一时刻整段渲染一样；封闭的段不再变；不是追加就从头来。
import { act, render } from '@testing-library/react'
import { StrictMode } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { Markdown, MarkdownView, type LocalFiles } from './Markdown'
import { advanceSplit, EMPTY_SPLIT, type StreamSplit } from './markdownStream'

const SAMPLES: Record<string, string> = {
  paragraphs: 'First paragraph with *emphasis* and `code`.\nSecond line of it.\n\nAnother paragraph.\n\n\nThird after two blank lines.\n',
  atxHeadings: '# Title\n\nText under it.\n## Sub ##\n### Third\nplain\n',
  setextHeadings: 'Heading one\n===\n\nHeading two\n---\n\nParagraph\nwith two lines\n---\n',
  nestedLists: '- a\n- b\n  - b1\n  - b2\n    1. deep\n    2. deeper\n- c\n\nafter the list\n',
  looseLists: '1. one\n\n2. two\n\n   continued paragraph of two\n3. three\n\n- other marker\n* yet another\n\ntext\n',
  taskLists: '- [ ] todo\n- [x] done\n  - [ ] nested todo\n\nDone.\n',
  fencedClosed: 'Before\n\n```ts\nconst a = 1\n\n\nconst b = 2\n```\n\nAfter\n\n~~~\ntilde fence\n~~~\n',
  fencedUnclosed: 'Intro\n\n```python\ndef f():\n\n    return 1\n\n\nprint(f())\n',
  indentedCode: 'Para\n\n    indented code\n\n    still code after blank\n\nback to text\n',
  blockquotes: '> quoted line\nlazy continuation\n> > nested quote\n\n> second quote\n\n- > quote in list\n  lazy?\n\nend\n',
  tables: '| a | b |\n|---|:-:|\n| 1 | 2 |\n| 3 | 4 |\n\nText\n\nx | y\n-- | --\nz | w\n',
  thematicBreaks: 'one\n\n---\n\ntwo\n***\nthree\n\n_ _ _\n',
  htmlBlocks: '<div>\n*not emphasis*\n</div>\n\n<!-- a comment\nspanning lines -->\n\ntext with <span>inline</span> html and Vec<String>\n\n<details>\n<summary>s</summary>\n\nbody\n\n</details>\n',
  linksImages:
    'See [site](https://example.com "title") and <https://auto.example>, www.example.com too.\n\n![alt](https://evil.example/x.png?d=1)\n\n![inline](data:image/png;base64,AAAA) [js](javascript:alert(1))\n',
  referenceLinks: 'Use [the docs][docs] and [inline][] here.\n\nMore text.\n\n> [quoted]\n\n[docs]: https://example.com/docs\n[inline]: /local "t"\n\n- [quoted]: https://q.example\n',
  footnotes: 'A claim[^1] and another[^note].\n\nMiddle paragraph.\n\n[^1]: First footnote.\n[^note]: Named footnote\n    with continuation.\n',
  cjk: '# 标题\n\n这是一段中文，**加粗**和`代码`。\n第二行没有空格。\n\n- 列表一\n- 列表二\n\n> 引用：日本語のテキスト、한국어 텍스트。\n',
  listContinuations: '- a\n\n- b\n\n  continued\n\n-\n\n1. x\n\n  2. y\n\n10) z\n\n> q\n\n> r\n\n* s\n\n      code or not\n\n+ t\n+\n\npara\n',
  tabsAndIndent: '-\tone\n\n\ttab code\n\n  - two\n\n      deeper\n\n   indented para\n\n\t- tab list\n',
  crlf: 'one\r\n\r\ntwo\r\n- a\r\n- b\r\n\r\n```\r\ncode\r\n```\r\nend\r\n',
  bom: 'a\n\n\uFEFF# b\n\nc\n',
  mixed:
    'Intro **bold**\n\n## Steps\n\n1. Do this\n2. Then `that`\n\n```bash\nnpm test\n```\n\n| k | v |\n|---|---|\n| x | 1 |\n\n> note\n\n---\n\nDone.',
}

function html(text: string, split: StreamSplit | null): string {
  return renderToStaticMarkup(<MarkdownView text={text} split={split} streaming />)
}

/** 按给定的切法喂前缀，每一步都比较分段渲染和整段渲染。返回最后的状态。 */
function feed(text: string, ends: number[]): StreamSplit {
  let s = EMPTY_SPLIT
  for (const end of ends) {
    const prefix = text.slice(0, end)
    s = advanceSplit(s, prefix)
    expect(s.text).toBe(prefix)
    expect(s.frozen.map((f) => f.text).join('') + prefix.slice(s.tailStart), `${JSON.stringify(prefix)}`).toBe(prefix)
    expect(html(prefix, s), JSON.stringify(prefix)).toBe(html(prefix, null))
  }
  return s
}

function everyChar(text: string): number[] {
  return Array.from({ length: text.length + 1 }, (_, i) => i)
}

/** 每次追加 1–`max` 个字符（可重复的伪随机），模拟一帧里到了好几个 delta。 */
function randomChunks(text: string, seed: number, max: number): number[] {
  const out: number[] = []
  let x = seed
  for (let i = 0; i < text.length; ) {
    x = (x * 1103515245 + 12345) % 2147483648
    i = Math.min(text.length, i + 1 + (x % max))
    out.push(i)
  }
  return out
}

describe('streamed Markdown renders the same as the whole text', () => {
  for (const [name, text] of Object.entries(SAMPLES)) {
    it(`${name}: every prefix`, () => {
      feed(text, everyChar(text))
    }, 30_000)
    it(`${name}: multi-character chunks`, () => {
      for (const seed of [1, 7, 42]) feed(text, randomChunks(text, seed, 24))
    }, 30_000)
  }

  it('a long message with every sample, fed in chunks', () => {
    // 不带定义和脚注的样例：整条消息一直保持分段，样例之间的接缝也被检查到
    const text = Object.entries(SAMPLES)
      .filter(([name]) => name !== 'referenceLinks' && name !== 'footnotes')
      .map(([, t]) => t)
      .join('\n\n')
    for (const seed of [3, 11]) expect(feed(text, randomChunks(text, seed, 40)).whole).toBe(false)
  }, 60_000)

  it('freezes leading blocks as they close', () => {
    const s = feed(SAMPLES.mixed!, everyChar(SAMPLES.mixed!))
    expect(s.whole).toBe(false)
    expect(s.frozen.length).toBeGreaterThan(5)
    // 最后一块的第一行还没换行：前一块（分隔线）也留在尾巴里
    expect(s.text.slice(s.tailStart)).toBe('---\n\nDone.')
  })

  it('falls back to the whole text for the rest of the stream once a definition or footnote appears', () => {
    for (const name of ['referenceLinks', 'footnotes'] as const) {
      const s = feed(SAMPLES[name]!, everyChar(SAMPLES[name]!))
      expect(s.whole, name).toBe(true)
      // 之后再追加也保持整段
      expect(advanceSplit(s, `${s.text}\n\nmore\n\nand more`).whole).toBe(true)
    }
    // 嵌在列表里的定义也算
    expect(advanceSplit(EMPTY_SPLIT, 'a\n\n- [x]: https://x.example\n\nb').whole).toBe(true)
  })
})

describe('advanceSplit', () => {
  it('returns the same state when the text did not change', () => {
    const s = advanceSplit(EMPTY_SPLIT, 'a\n\nb')
    expect(advanceSplit(s, 'a\n\nb')).toBe(s)
  })

  it('keeps frozen segments as the same objects across appends', () => {
    const a = advanceSplit(EMPTY_SPLIT, 'one\n\ntwo\n\nthree\n')
    expect(a.frozen.map((f) => f.text)).toEqual(['one\n\n', 'two\n\n'])
    const b = advanceSplit(a, 'one\n\ntwo\n\nthree\n\nfour\n')
    expect(b.frozen[0]).toBe(a.frozen[0])
    expect(b.frozen[1]).toBe(a.frozen[1])
    expect(b.frozen.map((f) => f.start)).toEqual([0, 5, 10])
    expect(b.text.slice(b.tailStart)).toBe('four\n')
  })

  it("does not close a block while the next block's first line is still being written", () => {
    // `2` 是新段落，再来一个 `.` 就是列表的第二项
    const a = advanceSplit(EMPTY_SPLIT, '1. one\n\n2')
    expect(a.frozen).toEqual([])
    const b = advanceSplit(a, '1. one\n\n2.')
    expect(html(b.text, b)).toBe(html(b.text, null))
    expect(advanceSplit(EMPTY_SPLIT, '1. one\n\npara\n').frozen.map((f) => f.text)).toEqual(['1. one\n\n'])
  })

  it('starts over when the text is not an extension of the previous one', () => {
    const a = advanceSplit(EMPTY_SPLIT, 'one\n\ntwo\n\nthree')
    for (const next of ['one\n\ntwo', 'ONE\n\ntwo\n\nthree and more', 'other message\n\nx']) {
      const b = advanceSplit(a, next)
      expect(b).toEqual(advanceSplit(EMPTY_SPLIT, next))
      expect(html(next, b)).toBe(html(next, null))
    }
    // 整段模式也会被重置
    const w = advanceSplit(EMPTY_SPLIT, '[a]: https://x.example\n\ntext')
    expect(w.whole).toBe(true)
    expect(advanceSplit(w, 'fresh\n\nstart').whole).toBe(false)
  })

  it('keeps the parsed tail bounded by the last block in a long multi-block message', () => {
    let s = EMPTY_SPLIT
    let text = ''
    for (let i = 0; i < 400; i++) {
      text += `Paragraph number ${i} with some words in it.\n\n`
      s = advanceSplit(s, text)
      expect(text.length - s.tailStart).toBeLessThan(80)
    }
    expect(s.frozen.length).toBe(399)
  })

  it('only cuts at line starts', () => {
    const s = advanceSplit(EMPTY_SPLIT, '  - item\n\n      not code\n\n   para\n\nx')
    for (const f of s.frozen) expect(f.start === 0 || s.text[f.start - 1] === '\n').toBe(true)
    expect(html(s.text, s)).toBe(html(s.text, null))
  })
})

describe('Markdown while streaming', () => {
  it('does not re-create the DOM of frozen blocks as the text grows, nor when the stream ends', () => {
    const { container, rerender } = render(
      <StrictMode>
        <Markdown text={'# Title\n\nfirst para\n\nsec'} streaming />
      </StrictMode>,
    )
    const md = container.querySelector('.md')!
    expect(md.classList.contains('stream-caret')).toBe(true)
    const h1 = md.querySelector('h1')!
    const p1 = md.querySelector('p')!
    for (const t of ['# Title\n\nfirst para\n\nsecond para', '# Title\n\nfirst para\n\nsecond para\n\n- a\n- b', '# Title\n\nfirst para\n\nsecond para\n\n- a\n- b\n\nend']) {
      act(() =>
        rerender(
          <StrictMode>
            <Markdown text={t} streaming />
          </StrictMode>,
        ),
      )
      expect(md.querySelector('h1')).toBe(h1)
      expect(md.querySelector('p')).toBe(p1)
      expect(md.innerHTML).toBe(renderToStaticMarkup(<MarkdownView text={t} split={null} streaming />).replace(/^<div class="md stream-caret">|<\/div>$/g, ''))
    }
    const p2 = md.querySelectorAll('p')[1]!
    const ul = md.querySelector('ul')!
    expect(p2.textContent).toBe('second para')
    const final = '# Title\n\nfirst para\n\nsecond para\n\n- a\n- b\n\nend.'
    act(() =>
      rerender(
        <StrictMode>
          <Markdown text={final} />
        </StrictMode>,
      ),
    )
    expect(md.classList.contains('stream-caret')).toBe(false)
    expect(container.innerHTML).toBe(renderToStaticMarkup(<MarkdownView text={final} split={null} />))
    // 流式结束不换成整段渲染：已经渲染的块（第一块之后的也一样）还是原来的 DOM 节点
    expect(md.querySelector('h1')).toBe(h1)
    expect(md.querySelector('p')).toBe(p1)
    expect(md.querySelectorAll('p')[1]).toBe(p2)
    expect(md.querySelector('ul')).toBe(ul)
  })

  it('renders text that never streamed in one pass', () => {
    const text = '# Title\n\nfirst para\n\n- a\n- b\n\nend.'
    const { container } = render(<Markdown text={text} />)
    expect(container.innerHTML).toBe(renderToStaticMarkup(<MarkdownView text={text} split={null} />))
  })

  it('applies local file handling and remote image gating to frozen blocks too', () => {
    const local: LocalFiles = {
      resolve: (url) => (url.startsWith('../') ? null : `/proj/${url}`),
      image: (path) => <span data-testid="local-image">{path}</span>,
      link: (path, children) => (
        <a data-testid="local-link" data-path={path}>
          {children}
        </a>
      ),
    }
    const head = 'intro\n\nsee [a file](src/a.ts) and ![pic](img/p.png) and ![remote](https://evil.example/x.png?d=1)\n\n'
    const { container, rerender } = render(<Markdown text={`${head}tail`} streaming local={local} />)
    for (const t of [`${head}tail grows\n\nmore\n`, `${head}tail grows\n\nmore\n\nend`]) {
      rerender(<Markdown text={t} streaming local={local} />)
      const link = container.querySelector('[data-testid="local-link"]')!
      expect(link.getAttribute('data-path')).toBe('/proj/src/a.ts')
      expect(container.querySelector('[data-testid="local-image"]')!.textContent).toBe('/proj/img/p.png')
      expect(container.querySelector('[data-testid="md-image-placeholder"]')!.getAttribute('data-host')).toBe('evil.example')
      expect(container.querySelector('img')).toBeNull()
      expect(container.innerHTML).toBe(renderToStaticMarkup(<MarkdownView text={t} split={null} streaming local={local} />))
    }
  })
})
