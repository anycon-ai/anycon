import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { Markdown, type LocalFiles } from './Markdown'

const ref = (kind: string, ...values: string[]) => '\uE200' + [kind, ...values].join('\uE202') + '\uE201'
const task = ref('genui', '{"display_automation":{"automation_id":"Automation_123456789abcdef01234"}}')

describe('assistant content references', () => {
  it('keeps the original text and shows a read-only automation and list', async () => {
    const user = userEvent.setup()
    const { container } = render(<Markdown assistant text={'**Done**\n\n' + task + ref('genui', '{"list_automations":{}}')} />)
    expect(container.querySelector('strong')).toHaveTextContent('Done')
    expect(container).toHaveTextContent('Codex automation')
    expect(container).toHaveTextContent('12345678…1234')
    expect(container).toHaveTextContent('Codex automation list')
    expect(container).not.toHaveTextContent('display_automation')
    expect(screen.queryByRole('link')).toBeNull()
    await user.click(screen.getByRole('button', { name: 'Show original text for Codex automation' }))
    expect(screen.getByRole('dialog').querySelector('pre')?.textContent).toBe(task)
    await user.keyboard('{Escape}')
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('handles split references without swallowing unfinished text at the end of a turn', () => {
    const part = 'Hello ' + task.slice(0, -2)
    const { container, rerender } = render(<Markdown assistant streaming text={part} />)
    expect(container.textContent).toBe('Hello ')
    rerender(<Markdown assistant streaming text={'Hello ' + task + ' world'} />)
    expect(container).toHaveTextContent('Hello Codex automation')
    expect(container).toHaveTextContent('world')
    rerender(<Markdown assistant text={part} />)
    expect(container.textContent).toBe(part)
  })

  it('keeps unknown and malformed payloads inert, even when they contain Markdown', async () => {
    const raw = ref('genui', JSON.stringify({ new_widget: { payload: '![x](a.png) [a](https://example.com) **stay** <img src=x>' } }))
    const resolve = vi.fn()
    const { container } = render(<Markdown assistant local={{ resolve, image: vi.fn(), link: vi.fn() }} text={'Before ' + raw + ref('genui', '{bad') + ref('other', 'hidden') + ' after'} />)
    expect(container).toHaveTextContent('new_widget')
    expect(container).not.toHaveTextContent('hidden')
    expect(container).toHaveTextContent('after')
    expect(screen.getAllByTestId('assistant-marker')).toHaveLength(3)
    await userEvent.click(screen.getAllByRole('button')[0]!)
    expect(screen.getByRole('dialog').querySelector('pre')?.textContent).toBe(raw)
    expect(document.querySelector('img, a, strong')).toBeNull()
    expect(resolve).not.toHaveBeenCalled()
  })

  it('handles citations in prose without treating source IDs as links', () => {
    const { container } = render(<Markdown assistant text={'First' + ref('cite', 'turn0view1', 'turn0search2') + ', second' + ref('filecite', 'turn0file0') + ref('cite', 'https://example.org/doc') + '.'} />)
    expect(container).toHaveTextContent('Web source')
    expect(container).toHaveTextContent('File reference')
    expect(container).not.toHaveTextContent('turn0')
    expect(screen.getByRole('link')).toHaveAttribute('href', 'https://example.org/doc')
    expect(screen.getByRole('link')).toHaveAttribute('rel', 'noopener noreferrer')
  })

  it('leaves example code, links and non-assistant Markdown alone', () => {
    const ticks = String.fromCharCode(96)
    const { container, rerender } = render(<Markdown assistant streaming text={ticks + task + ticks + '\n\n~~~\n' + task + '\n~~~\n\n[' + task + '](https://example.org)'} />)
    expect(container.querySelector('code')).toHaveTextContent(task)
    expect(screen.getByTestId('code-block')).toHaveTextContent(task)
    expect(screen.getByRole('link')).toHaveTextContent(task)
    expect(screen.queryByTestId('assistant-marker')).toBeNull()
    rerender(<Markdown text={task} />)
    expect(container.textContent).toBe(task)
  })
})

describe('assistant directives', () => {
  it('resolves explicit project paths locally and never runs visualization HTML', () => {
    const local: LocalFiles = {
      resolve: (path) => path.startsWith('/project/') ? path.slice(1) : null,
      image: vi.fn(),
      link: (path, children) => <a href={'/files/' + path}>{children}</a>,
    }
    const { container } = render(<Markdown assistant local={local} text={':codex-file-citation{path="/project/a b.xlsx" purpose="output"} ' + ref('visualize', '{"path":"/project/chart.html"}') + ' ::codex-inline-vis{file="outside.html"}'} />)
    expect(screen.getByRole('link', { name: '/project/a b.xlsx' })).toHaveAttribute('href', '/files/project/a b.xlsx')
    expect(screen.getByRole('link', { name: '/project/chart.html' })).toHaveAttribute('href', '/files/project/chart.html')
    expect(container).toHaveTextContent('outside.html')
    expect(container.querySelector('iframe, script')).toBeNull()
    expect(screen.getAllByRole('link')).toHaveLength(2)
  })

  it('shows review text and follow-up prompts without running them or creating unsafe links', () => {
    const { container } = render(<Markdown assistant text={':codex-followup[Check]{prompt="Run tests"}\n::code-comment{title="Bug" body="Keep \\"x}\\" here" file="a.ts" start=4 end=8}\n::git-create-pr{cwd="/work" branch="fix" url="javascript:alert(1)"} ::git-push{cwd="/work" branch="fix"}'} />)
    expect(container).toHaveTextContent('Run tests')
    expect(container).toHaveTextContent('a.ts:4–8')
    expect(container).toHaveTextContent('Keep "x}" here')
    expect(container).toHaveTextContent('Pull request')
    expect(container).toHaveTextContent('Git push')
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('shows where a file citation points, the priority of a comment and a draft pull request', () => {
    const { container } = render(<Markdown assistant text={[
      ':codex-file-citation{path="/a.xlsx" purpose="source" sheet="Revenue Model" range="C27"}',
      ':codex-file-citation{path="/b.docx" purpose="source" page_number="4"}',
      '::code-comment{title="Off by one" body="b" file="a.ts" priority=2}',
      '::code-comment{title="[P1] Leak" body="b" file="a.ts" priority=1}',
      '::git-create-pr{cwd="/w" branch="fix" url="https://example.org/pull/1" isDraft=true}',
    ].join('\n\n')} />)
    expect(container).toHaveTextContent('/a.xlsx · Revenue Model!C27')
    expect(container).toHaveTextContent('/b.docx · page 4')
    expect(container).toHaveTextContent('[P2] Off by one')
    expect(container.textContent?.match(/\[P1\]/g)).toHaveLength(1)
    expect(container).toHaveTextContent('Draft pull request')
  })

  it('shows created tasks and saved templates', () => {
    const { container } = render(<Markdown assistant text={'::created-thread{threadId="01a1c31b-4f2b-7b33-93f0-27541e909521"}\n\n::created-thread{clientThreadId="c1"}\n\n::artifact-template{skill_name="weekly" skill_directory="/s/weekly" display_name="Weekly report" artifact_kind="document"}'} />)
    expect(screen.getAllByTestId('assistant-marker').map((m) => m.textContent)).toEqual(['Codex task01a1c31b…9521', 'Codex tasksetting up its worktree', 'Codex templateWeekly report · /s/weekly'])
    expect(container).not.toHaveTextContent('::')
  })

  it('folds an unknown directive only when it has a line of its own', async () => {
    const raw = '::deploy-receipt{service="shop" region="us"}'
    const { container, rerender } = render(<Markdown assistant text={'Done\n' + raw + '\n\n- ' + raw} />)
    expect(screen.getAllByTestId('assistant-marker')).toHaveLength(2)
    expect(container).toHaveTextContent('Unknown marker')
    expect(container).not.toHaveTextContent('us')
    await userEvent.click(screen.getAllByRole('button')[0]!)
    expect(screen.getByRole('dialog').querySelector('pre')?.textContent).toBe(raw)
    await userEvent.keyboard('{Escape}')
    for (const text of ['Use ' + raw + ' here', '::before{}', '::before{ content: "x" }', 'std::vec{a=1}', '::Config{a=1}', 'key:value{a="1"}']) {
      rerender(<Markdown assistant text={text} />)
      expect(container.textContent).toBe(text)
      expect(screen.queryByTestId('assistant-marker')).toBeNull()
    }
  })
})

describe('assistant containers', () => {
  const email = ':::writing{variant="email" id="48217" subject="Launch"}'
  const cards = () => screen.queryAllByTestId('assistant-container')

  it('shows a draft as a card and copies only its body', async () => {
    const user = userEvent.setup()
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue()
    const text = 'Intro\n' + email + '\nDear **A**,\n\n- one\n- two\n:::\nAfter'
    const { container } = render(<Markdown assistant text={text} />)
    expect(cards()).toHaveLength(1)
    const card = within(cards()[0]!)
    expect(cards()[0]).toHaveTextContent('Email draftLaunch')
    expect(cards()[0]!.querySelector('strong')).toHaveTextContent('A')
    expect(card.getAllByRole('listitem').map((li) => li.textContent)).toEqual(['one', 'two'])
    expect(cards()[0]).not.toHaveTextContent('After')
    expect(container).toHaveTextContent('After')
    expect(container).not.toHaveTextContent(':::')
    await user.click(card.getByRole('button', { name: 'Copy' }))
    expect(writeText).toHaveBeenCalledWith('Dear **A**,\n\n- one\n- two')
    await user.click(card.getByRole('button', { name: 'Show original text for Email draft' }))
    expect(screen.getByRole('dialog').querySelector('pre')?.textContent).toBe(text.slice(6, -6))
  })

  it('shows questions with the recommended option and nothing to press but the original text', () => {
    render(<Markdown assistant text={':::question_for_user{recommend=2}\n\n### Where?\n\n1. **Storage**\n   _A link._\n\n2. **Response**\n   _Simple._\n\n:::\n\n:::question_for_user{recommend=1}\nWhich?\n\n1. Postgres\n   detail\n2. SQLite\n:::\n\n:::question_for_user\nAnything else?\n:::'} />)
    expect(cards()).toHaveLength(3)
    expect(screen.getByRole('heading', { name: 'Where?' })).toBeInTheDocument()
    expect(screen.getAllByRole('listitem').map((li) => li.textContent?.replace(/\s+/g, ' ').trim())).toEqual(['Storage A link.', 'ResponseRecommended Simple.', 'PostgresRecommended detail', 'SQLite'])
    expect(screen.getAllByRole('listitem').map((li) => li.querySelectorAll('br').length)).toEqual([1, 1, 1, 0])
    expect(screen.getAllByRole('button')).toHaveLength(3)
  })

  it('ignores a recommended number that is not in the list', () => {
    render(<Markdown assistant text={':::question_for_user{recommend=9}\nWhich?\n\n1. A\n:::'} />)
    expect(cards()).toHaveLength(1)
    expect(screen.queryByText('Recommended')).toBeNull()
  })

  it.each([
    ['a table', '| a |\n|---|\n| b |'],
    ['a quote', '> q'],
    ['a fence inside a code block', '~~~\n:::\n~~~'],
    ['a nested container', ':::note\nn\n:::\nrest'],
  ])('ends the card at its own closing line after %s', (_name, body) => {
    const { container } = render(<Markdown assistant text={email + '\n' + body + '\n:::\nAfter'} />)
    expect(cards()).toHaveLength(1)
    expect(cards()[0]).not.toHaveTextContent('After')
    expect(container.querySelector('.md')?.lastElementChild).toHaveTextContent('After')
  })

  it.each([
    ['CRLF line endings', email + '\r\nbody\r\n:::\r\nAfter'],
    ['spaces and tabs after the fences', email + '\t \nbody\n:::\t\nAfter'],
    ['a byte order mark', '\uFEFF' + email + '\nbody\n:::\nAfter'],
    ['a block quote', '> ' + email + '\n> body\n> :::\n\nAfter'],
  ])('accepts %s', (_name, text) => {
    const { container } = render(<Markdown assistant text={text} />)
    expect(cards()).toHaveLength(1)
    expect(cards()[0]).toHaveTextContent('body')
    expect(container).not.toHaveTextContent(':::')
  })

  it('keeps links defined outside the card working', () => {
    render(<Markdown assistant text={email + '\nSee [doc][1].\n:::\n\n[1]: https://example.org/doc'} />)
    expect(within(cards()[0]!).getByRole('link', { name: 'doc' })).toHaveAttribute('href', 'https://example.org/doc')
  })

  it('opens the card while its text is still arriving, and shows the text as is when it never closes', () => {
    const part = email + '\nDear'
    const { container, rerender } = render(<Markdown assistant streaming text={part} />)
    expect(cards()).toHaveLength(1)
    expect(container).not.toHaveTextContent(':::')
    rerender(<Markdown assistant text={part} />)
    expect(cards()).toHaveLength(0)
    expect(container).toHaveTextContent(email)
    expect(container).toHaveTextContent('Dear')
  })

  it('shows the content of an unknown container with attributes, and leaves other uses of ::: alone', () => {
    const { container, rerender } = render(<Markdown assistant text={':::poll{id="3"}\n**Q**\n:::'} />)
    expect(cards()[0]).toHaveTextContent('Unknown markerpoll')
    expect(cards()[0]!.querySelector('strong')).toHaveTextContent('Q')
    rerender(<Markdown assistant text={':::note\ntext\n:::'} />)
    expect(cards()).toHaveLength(0)
    expect(container.textContent?.replace(/\s+/g, '')).toBe(':::notetext:::')
    rerender(<Markdown assistant text={'~~~markdown\n' + email + '\nbody\n:::\n~~~'} />)
    expect(cards()).toHaveLength(0)
    expect(screen.getByTestId('code-block')).toHaveTextContent(email)
    rerender(<Markdown text={email + '\nbody\n:::'} />)
    expect(cards()).toHaveLength(0)
    expect(container).toHaveTextContent(email)
  })
})

describe('codex:// links', () => {
  it('opens the pull request a review link names and never links to codex:// itself', async () => {
    const thread = 'codex://threads/01a1c31b'
    const { container, rerender } = render(<Markdown assistant text={`[a.ts](codex://review?pr=https%3A%2F%2Fexample.org%2Facme%2Fshop%2Fpull%2F12&path=src%2Fa.ts&line=42&side=right) [bad](codex://review?pr=javascript%3Aalert(1)) [task](${thread})`} />)
    const link = screen.getByRole('link')
    expect(link).toHaveTextContent('a.ts')
    expect(link).toHaveAttribute('href', 'https://example.org/acme/shop/pull/12')
    expect(link).toHaveAttribute('title', expect.stringContaining('src/a.ts:42'))
    expect(container).toHaveTextContent('bad')
    expect(container).toHaveTextContent('task')
    await userEvent.click(screen.getAllByRole('button', { name: 'Show original text for Codex link' })[1]!)
    expect(screen.getByRole('dialog').querySelector('pre')?.textContent).toBe(thread)
    rerender(<Markdown text={`[task](${thread})`} />)
    expect(container.querySelector('[href^="codex"]')).toBeNull()
  })
})
