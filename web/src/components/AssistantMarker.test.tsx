import { render, screen } from '@testing-library/react'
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
})
