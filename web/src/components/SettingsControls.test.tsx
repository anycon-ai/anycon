import { useState } from 'react'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { resolveDefaults, type Selection, type SettingsField } from '@/features/settings/resolve'
import type { AgentInfo, CommandInfo, ConfigOption } from '@/protocol'
import { mockAgent, nodeEntry } from '@/test/factories'
import { useNodes } from '@/stores/nodes'
import { SettingsControls } from './SettingsControls'
import { chooseOption, optionsOf } from '@/test/select'

function Harness({ onChange, initial, agent = mockAgent(), ...rest }: { onChange?: (s: Selection) => void; initial?: Partial<Selection>; agent?: AgentInfo; dangerousForbidden?: boolean; disabled?: boolean; pending?: ReadonlySet<SettingsField>; layout?: 'inline' | 'stacked' }) {
  const [sel, setSel] = useState<Selection>({ ...resolveDefaults(agent, []), ...initial })
  return (
    <SettingsControls
      agent={agent}
      value={sel}
      onChange={(n) => {
        setSel(n)
        onChange?.(n)
      }}
      customKey="n:mock"
      idPrefix="option"
      {...rest}
    />
  )
}

describe('SettingsControls', () => {
  it('marks queued (not yet applied) controls in a subtler color with a tooltip, without adding any line', () => {
    const { container } = render(<Harness pending={new Set<SettingsField>(['model'])} />)
    // 模型和思考在同一颗按钮上：只有排队中的那段文字变浅
    const model = screen.getByTestId('option-model')
    expect(model).toHaveAttribute('data-pending', 'true')
    expect(within(model).getByText('Mock Large')).toHaveClass('text-fg-subtle')
    expect(model).toHaveAttribute('title', 'Change will apply when this turn ends.')
    expect(screen.getByTestId('option-thinking')).not.toHaveAttribute('data-pending')
    expect(screen.getByTestId('option-thinking')).not.toHaveClass('text-fg-subtle')
    expect(container.querySelector('p')).toBeNull()
  })
  it('marks only the thinking part of the shared trigger when only the thinking level is queued', () => {
    render(<Harness pending={new Set<SettingsField>(['thinking'])} />)
    const model = screen.getByTestId('option-model')
    expect(model).not.toHaveAttribute('data-pending')
    expect(within(model).getByText('Mock Large')).not.toHaveClass('text-fg-subtle')
    expect(screen.getByTestId('option-thinking')).toHaveAttribute('data-pending', 'true')
    expect(screen.getByTestId('option-thinking')).toHaveClass('text-fg-subtle')
    expect(model).toHaveAttribute('title', 'Change will apply when this turn ends.')
  })
  it('the offline reason wins over the queued hint', () => {
    render(<Harness disabled pending={new Set<SettingsField>(['model'])} />)
    expect(screen.getByTestId('option-model')).not.toHaveAttribute('data-pending')
  })
  it('shows model, thinking (for the selected model), mode and more-options, all driven by AgentInfo', async () => {
    const user = userEvent.setup()
    render(<Harness />)
    expect(screen.getByTestId('option-model')).toHaveTextContent('Mock Large')
    const thinking = screen.getByTestId('option-thinking')
    expect(thinking).toHaveAttribute('data-value', 'high')
    expect(thinking).toHaveTextContent('high')
    expect(thinking.querySelector('svg')).toBeNull()
    expect(screen.getByTestId('option-mode')).toHaveTextContent('Ask')
    expect(screen.getByTestId('option-more')).toBeInTheDocument()
    // 模型和思考共用一个弹层：打开之后上面是模型列表，下面是思考等级的滑块
    expect(screen.queryByTestId('option-thinking-slider')).toBeNull()
    await user.click(screen.getByTestId('option-model'))
    const popover = await screen.findByTestId('option-model-popover')
    expect(popover).toHaveAccessibleName('Model and thinking')
    expect(within(popover).getByRole('radio', { name: /Mock Large/ })).toHaveAttribute('aria-checked', 'true')
    expect(within(popover).getByRole('radio', { name: /Mock Small/ })).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByTestId('option-thinking-slider')).toHaveAttribute('data-value', 'high')
    expect(screen.getByTestId('option-thinking-current')).toHaveTextContent('high')
    expect(within(popover).getByRole('slider', { name: 'Thinking' })).toHaveAttribute('aria-valuetext', 'high')
  })

  it('names each trigger with the option and its current value, including a dangerous mode', () => {
    const { unmount } = render(<Harness />)
    expect(screen.getByRole('button', { name: 'Model: Mock Large, Thinking: high' })).toBe(screen.getByTestId('option-model'))
    expect(screen.getByRole('button', { name: 'Permission mode: Ask' })).toBe(screen.getByTestId('option-mode'))
    expect(screen.getByRole('button', { name: 'More' })).toBe(screen.getByTestId('option-more'))
    unmount()
    render(<Harness initial={{ mode: 'yolo' }} />)
    expect(screen.getByTestId('option-mode')).toHaveAccessibleName('Permission mode: YOLO, dangerous')
  })

  it('hides the thinking control for a model without thinking levels', () => {
    render(<Harness initial={{ model: 'mock-small', thinking: null }} />)
    expect(screen.queryByTestId('option-thinking')).toBeNull()
  })

  it('switching model reconciles the thinking level and reports it', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-model'))
    await user.click(await screen.findByTestId('option-model-mock-small'))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: 'mock-small', thinking: null }))
    expect(screen.queryByTestId('option-thinking')).toBeNull()
    // 弹层不关：滑块跟着模型消失 / 出现
    expect(screen.queryByTestId('option-thinking-slider')).toBeNull()
    await user.click(screen.getByTestId('option-model-mock-large'))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: 'mock-large', thinking: 'high' }))
    expect(screen.getByTestId('option-thinking-slider')).toHaveAttribute('data-value', 'high')
  })

  it('moves focus through the model list with the arrow keys without selecting, and selects with Enter', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-model'))
    const large = await screen.findByTestId('option-model-mock-large')
    expect(large).toHaveFocus()
    expect(screen.getByTestId('option-model-mock-small')).toHaveAttribute('tabindex', '-1')
    await user.keyboard('{ArrowDown}')
    expect(screen.getByTestId('option-model-mock-small')).toHaveFocus()
    expect(onChange).not.toHaveBeenCalled()
    await user.keyboard('{ArrowDown}')
    expect(large).toHaveFocus()
    await user.keyboard('{End}{Enter}')
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: 'mock-small' }))
  })

  it('steps the thinking slider with the keyboard, committing each step once', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-model'))
    const thumb = await screen.findByRole('slider', { name: 'Thinking' })
    act(() => thumb.focus())
    await user.keyboard('{ArrowLeft}')
    expect(onChange).toHaveBeenCalledTimes(1)
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ thinking: 'low' }))
    expect(thumb).toHaveAttribute('aria-valuetext', 'low')
    expect(screen.getByTestId('option-thinking')).toHaveAttribute('data-value', 'low')
  })

  it('plays the max-out moment only when the level is pulled up to the top, not when it already sits there', async () => {
    const levels = ['off', 'low', 'medium', 'high', 'max'].map((id) => ({ id, label: id }))
    const agent = mockAgent({ models: [{ id: 'deep', label: 'Deep', default: true, thinking: { options: levels, default: 'medium' } }, { id: 'flat', label: 'Flat', thinking: null }] })
    const user = userEvent.setup()
    const { unmount } = render(<Harness agent={agent} initial={{ model: 'deep', thinking: 'max' }} />)
    await user.click(screen.getByTestId('option-model'))
    const slider = await screen.findByTestId('option-thinking-slider')
    expect(slider).toHaveAttribute('data-max', 'true')
    expect(screen.getByTestId('option-thinking')).toHaveAttribute('data-max', 'true')
    expect(document.querySelector('.thinking-max-range')).not.toBeNull()
    expect(document.querySelector('.thinking-max-burst')).toBeNull()
    unmount()

    render(<Harness agent={agent} initial={{ model: 'deep', thinking: 'medium' }} />)
    expect(screen.getByTestId('option-thinking')).not.toHaveAttribute('data-max')
    await user.click(screen.getByTestId('option-model'))
    expect(await screen.findByTestId('option-thinking-slider')).not.toHaveAttribute('data-max')
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{End}')
    expect(screen.getByTestId('option-thinking-slider')).toHaveAttribute('data-max', 'true')
    expect(document.querySelectorAll('.thinking-max-burst .thinking-max-spark')).toHaveLength(6)
    expect(document.querySelector('.thinking-max-sheen')).not.toBeNull()
    // 挪开就卸掉，不留痕：滑块上只剩一个圆点，不是最高档的颜色
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{ArrowLeft}')
    expect(document.querySelector('.thinking-max-burst')).toBeNull()
    expect(document.querySelector('.thinking-max-range')).toBeNull()
    expect(screen.getByTestId('option-thinking-thumb').children).toHaveLength(1)
    expect(document.querySelector('.thinking-max-core')).toBeNull()
  })

  it('does not play the max-out moment when the level reaches the top from elsewhere after the user moved off it', async () => {
    const levels = ['low', 'medium', 'max'].map((id) => ({ id, label: id }))
    const agent = mockAgent({ models: [{ id: 'deep', label: 'Deep', default: true, thinking: { options: levels, default: 'medium' } }, { id: 'flat', label: 'Flat', thinking: null }] })
    const user = userEvent.setup()
    const base: Selection = { ...resolveDefaults(agent, []), model: 'deep', thinking: 'medium' }
    const props = { agent, onChange: () => {}, customKey: 'n:mock', idPrefix: 'option', layout: 'stacked' as const }
    const { rerender } = render(<SettingsControls {...props} value={base} />)
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{End}')
    rerender(<SettingsControls {...props} value={{ ...base, thinking: 'max' }} />)
    expect(document.querySelector('.thinking-max-burst')).not.toBeNull()
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{Home}')
    rerender(<SettingsControls {...props} value={{ ...base, thinking: 'low' }} />)
    // 别的设备改成了 max：渐变照常，动效不放
    rerender(<SettingsControls {...props} value={{ ...base, thinking: 'max' }} />)
    expect(screen.getByTestId('option-thinking-slider')).toHaveAttribute('data-max', 'true')
    expect(document.querySelector('.thinking-max-burst')).toBeNull()
  })

  it('stacked layout: the slider sits in the sheet itself, and the model popover lists only models and closes on pick', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} layout="stacked" />)
    expect(screen.getByTestId('option-thinking')).toHaveAttribute('data-value', 'high')
    expect(within(screen.getByTestId('option-thinking')).getByRole('slider', { name: 'Thinking' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Model: Mock Large' })).toBe(screen.getByTestId('option-model'))
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{Home}')
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ thinking: 'low' }))
    await user.click(screen.getByTestId('option-model'))
    const popover = await screen.findByTestId('option-model-popover')
    expect(within(popover).queryByRole('slider')).toBeNull()
    await user.click(within(popover).getByTestId('option-model-mock-small'))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: 'mock-small', thinking: null }))
    expect(screen.queryByTestId('option-model-popover')).toBeNull()
    expect(screen.queryByTestId('option-thinking')).toBeNull()
  })

  it('shows only the thinking part when the agent has a single model', async () => {
    const agent = mockAgent({ models: [{ id: 'only', label: 'Only', default: true, thinking: { options: [{ id: 'low', label: 'low' }, { id: 'high', label: 'high' }], default: 'low' } }] })
    const user = userEvent.setup()
    render(<Harness agent={agent} initial={{ model: 'only', thinking: 'low' }} />)
    expect(screen.queryByTestId('option-model')).toBeNull()
    expect(screen.getByRole('button', { name: 'Thinking: low' })).toBe(screen.getByTestId('option-thinking-trigger'))
    await user.click(screen.getByTestId('option-thinking-trigger'))
    const popover = await screen.findByTestId('option-model-popover')
    expect(popover).toHaveAccessibleName('Thinking')
    expect(within(popover).queryByRole('radiogroup')).toBeNull()
  })

  it('jumps to the first thinking level with Home', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-thinking'))
    act(() => screen.getByTestId('option-thinking-thumb').focus())
    await user.keyboard('{Home}')
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ thinking: 'low' }))
    expect(screen.getByTestId('option-thinking')).toHaveAttribute('data-value', 'low')
  })

  it('asks for confirmation before enabling a dangerous mode, and shows it in red', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-mode'))
    await user.click(await screen.findByTestId('option-mode-yolo'))
    expect(onChange).not.toHaveBeenCalled()
    expect(await screen.findByTestId('danger-confirm')).toBeInTheDocument()
    await user.click(screen.getByTestId('danger-confirm-submit'))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ mode: 'yolo' }))
    expect(screen.getByTestId('option-mode')).toHaveAttribute('data-risk', 'dangerous')
  })

  it('cancelling the confirmation keeps the previous mode', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-mode'))
    await user.click(await screen.findByTestId('option-mode-yolo'))
    await user.click(await screen.findByRole('button', { name: 'Cancel' }))
    expect(onChange).not.toHaveBeenCalled()
    expect(screen.getByTestId('option-mode')).toHaveAttribute('data-value', 'ask')
  })

  it('applies a safe mode immediately and disables dangerous ones when the node forbids them', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} dangerousForbidden />)
    await user.click(screen.getByTestId('option-mode'))
    expect(await screen.findByTestId('option-mode-yolo')).toHaveAttribute('aria-disabled', 'true')
    await user.click(screen.getByTestId('option-mode-plan'))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ mode: 'plan' }))
  })

  it('renders generic agent options in the More popover', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Harness onChange={onChange} />)
    await user.click(screen.getByTestId('option-more'))
    await user.click(await screen.findByRole('switch', { name: 'Verbose' }))
    expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ options: { verbose: true } }))
  })

  it('disables everything when locked', () => {
    render(<Harness disabled />)
    expect(screen.getByTestId('option-model')).toBeDisabled()
    expect(screen.getByTestId('option-mode')).toBeDisabled()
  })

  describe('text options with choices', () => {
    const advisor: ConfigOption = {
      id: 'advisor_model',
      label: 'Advisor model',
      kind: 'text',
      default: 'off',
      choices: [
        { id: 'off', label: 'Off' },
        { id: 'opus', label: 'Opus' },
      ],
    }
    function Opts({ option, initial, onChange }: { option: ConfigOption; initial?: unknown; onChange?: (s: Selection) => void }) {
      const agent = mockAgent({ options: [option] })
      const [sel, setSel] = useState<Selection>({ ...resolveDefaults(agent, []), options: { [option.id]: initial ?? option.default } })
      return (
        <SettingsControls
          agent={agent}
          value={sel}
          onChange={(n) => {
            setSel(n)
            onChange?.(n)
          }}
          customKey="n:mock"
          idPrefix="option"
        />
      )
    }
    async function openMore(user: ReturnType<typeof userEvent.setup>) {
      await user.click(screen.getByTestId('option-more'))
      return screen.findByLabelText('Advisor model')
    }

    it('renders a pick list and reports the chosen id', async () => {
      const onChange = vi.fn()
      const user = userEvent.setup()
      render(<Opts option={advisor} onChange={onChange} />)
      const select = await openMore(user)
      expect(select).toHaveRole('combobox')
      expect((await optionsOf(user, select)).map((o) => o.label)).toEqual(['Off', 'Opus'])
      await chooseOption(user, select, 'opus')
      expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ options: expect.objectContaining({ advisor_model: 'opus' }) }))
    })

    it('keeps a stored value that is no longer in the list, shown and selected', async () => {
      const user = userEvent.setup()
      render(<Opts option={advisor} initial="claude-gone-1" />)
      const select = await openMore(user)
      expect(select).toHaveAttribute('data-value', 'claude-gone-1')
      expect(select).toHaveTextContent(/^claude-gone-1$/)
      expect((await optionsOf(user, select)).map((o) => o.label)).toEqual(['claude-gone-1', 'Off', 'Opus'])
    })

    it('stays a plain input without choices', async () => {
      const user = userEvent.setup()
      render(<Opts option={{ ...advisor, choices: [] }} />)
      const input = await openMore(user)
      expect(input.tagName).toBe('INPUT')
    })
  })
})

describe('More popover: compact rows', () => {
  const options: ConfigOption[] = [
    { id: 'fast', label: 'Fast mode', kind: 'bool', default: false, description: 'Faster output.' },
    { id: 'plain', label: 'Plain', kind: 'bool', default: false },
    { id: 'effort', label: 'Effort', kind: 'text', default: '', description: 'How hard to think.' },
  ]
  function Opts({ initial }: { initial?: Record<string, unknown> }) {
    const agent = mockAgent({ options })
    const [sel, setSel] = useState<Selection>({ ...resolveDefaults(agent, []), options: initial ?? {} })
    return <SettingsControls agent={agent} value={sel} onChange={setSel} customKey="n:mock" idPrefix="option" />
  }

  it('hides descriptions until the info button is pressed, in place and without touching the switch', async () => {
    const user = userEvent.setup()
    render(<Opts />)
    await user.click(screen.getByTestId('option-more'))
    const info = await screen.findByTestId('option-extra-fast-info')
    expect(info).toHaveAttribute('aria-expanded', 'false')
    expect(info).toHaveAccessibleName('About Fast mode')
    expect(screen.getByTestId('option-extra-fast-description')).not.toBeVisible()
    expect(screen.getByRole('switch', { name: 'Fast mode' })).toHaveAccessibleDescription('Faster output.')
    await user.click(info)
    expect(info).toHaveAttribute('aria-expanded', 'true')
    expect(info.getAttribute('aria-controls')).toBe(screen.getByTestId('option-extra-fast-description').id)
    expect(screen.getByTestId('option-extra-fast-description')).toBeVisible()
    expect(screen.getByRole('switch', { name: 'Fast mode' })).not.toBeChecked()
    await user.click(info)
    expect(screen.getByTestId('option-extra-fast-description')).not.toBeVisible()
    // 文本选项同样
    await user.click(screen.getByTestId('option-extra-effort-info'))
    expect(screen.getByTestId('option-extra-effort-description')).toHaveTextContent('How hard to think.')
  })

  it('has no info button for an option without a description', async () => {
    const user = userEvent.setup()
    render(<Opts />)
    await user.click(screen.getByTestId('option-more'))
    await screen.findByTestId('option-extra-plain')
    expect(screen.queryByTestId('option-extra-plain-info')).toBeNull()
  })

  it('counts the options that differ from the default on the trigger', () => {
    const { unmount } = render(<Opts />)
    expect(screen.getByTestId('option-more')).toHaveAccessibleName('More')
    unmount()
    render(<Opts initial={{ fast: true, plain: true, effort: '' }} />)
    expect(screen.getByTestId('option-more')).toHaveAccessibleName('More, 2 changed')
    expect(screen.getByTestId('option-more')).toHaveTextContent('2')
  })

  it('marks which rows differ from the default, including a default-on switch turned off', async () => {
    const user = userEvent.setup()
    const agent = mockAgent({ options: [...options, { id: 'checkpoints', label: 'Checkpoints', kind: 'bool', default: true }] })
    render(<SettingsControls agent={agent} value={{ ...resolveDefaults(agent, []), options: { fast: false, plain: false, effort: '', checkpoints: false } }} onChange={() => {}} customKey="n:mock" idPrefix="option" />)
    expect(screen.getByTestId('option-more')).toHaveAccessibleName('More, 1 changed')
    await user.click(screen.getByTestId('option-more'))
    expect(await screen.findByTestId('option-extra-checkpoints-changed')).toHaveTextContent('Changed')
    for (const id of ['fast', 'plain', 'effort']) expect(screen.queryByTestId(`option-extra-${id}-changed`)).toBeNull()
  })
})

describe('SettingsControls slash commands', () => {
  const cmds: CommandInfo[] = [
    { name: 'goal', description: 'Set a goal', argument_hint: '<text>' },
    { name: 'compact', description: 'Compact the conversation' },
  ]
  function renderWith(over: Partial<AgentInfo>, onInsertCommand: ((name: string, known: readonly string[]) => void) | undefined, extra: { disabled?: boolean } = {}) {
    const agent = mockAgent(over)
    return render(<SettingsControls agent={agent} value={resolveDefaults(agent, [])} onChange={() => {}} customKey="n:mock" idPrefix="option" onInsertCommand={onInsertCommand} {...extra} />)
  }

  it('is hidden without commands or without a handler', () => {
    const { unmount } = renderWith({}, vi.fn())
    expect(screen.queryByTestId('option-commands')).toBeNull()
    unmount()
    const r = renderWith({ commands: [] }, vi.fn())
    expect(screen.queryByTestId('option-commands')).toBeNull()
    r.unmount()
    renderWith({ commands: cmds }, undefined)
    expect(screen.queryByTestId('option-commands')).toBeNull()
  })

  it('shows even when the agent has no extra options, and stays usable while disabled', () => {
    renderWith({ commands: cmds, options: [] }, vi.fn(), { disabled: true })
    expect(screen.queryByTestId('option-more')).toBeNull()
    const btn = screen.getByRole('button', { name: 'Slash commands' })
    expect(btn).toBe(screen.getByTestId('option-commands'))
    expect(btn).toBeEnabled()
  })

  it('lists commands sorted by name with hints, and inserts + closes on click', async () => {
    const user = userEvent.setup()
    const onInsert = vi.fn()
    renderWith({ commands: cmds, label: 'Claude' }, onInsert)
    await user.click(screen.getByTestId('option-commands'))
    // 弹层的可访问名称是标题
    expect(await screen.findByRole('dialog', { name: 'Claude slash commands' })).toBeInTheDocument()
    const rows = screen.getAllByTestId(/^option-command-/)
    expect(rows.map((r) => r.getAttribute('data-testid'))).toEqual(['option-command-compact', 'option-command-goal'])
    expect(screen.getByTestId('option-command-goal')).toHaveTextContent('/goal<text>Set a goal')
    expect(screen.queryByTestId('option-commands-filter')).toBeNull()
    await user.click(screen.getByTestId('option-command-goal'))
    // 第二个参数是这个 agent 的全部命令名（草稿开头已有其中之一时替换）
    expect(onInsert).toHaveBeenCalledWith('goal', ['goal', 'compact'])
    expect(screen.queryByTestId('option-command-goal')).toBeNull()
  })

  it('has no filter with exactly 8 commands', async () => {
    const user = userEvent.setup()
    renderWith({ commands: Array.from({ length: 8 }, (_, i) => ({ name: `cmd${i}` })) }, vi.fn())
    await user.click(screen.getByTestId('option-commands'))
    expect(await screen.findAllByTestId(/^option-command-/)).toHaveLength(8)
    expect(screen.queryByTestId('option-commands-filter')).toBeNull()
  })

  it('filters by name, hint and description when there are more than 8 commands', async () => {
    const user = userEvent.setup()
    const many: CommandInfo[] = Array.from({ length: 9 }, (_, i) => ({ name: `cmd${i}`, description: i === 4 ? 'Needle in text' : null, argument_hint: i === 6 ? '<hay>' : null }))
    renderWith({ commands: many }, vi.fn())
    await user.click(screen.getByTestId('option-commands'))
    const filter = await screen.findByTestId('option-commands-filter')
    expect(screen.getAllByTestId(/^option-command-/)).toHaveLength(9)
    await user.type(filter, 'NEEDLE')
    expect(screen.getAllByTestId(/^option-command-/).map((r) => r.getAttribute('data-testid'))).toEqual(['option-command-cmd4'])
    await user.clear(filter)
    await user.type(filter, 'hay')
    expect(screen.getAllByTestId(/^option-command-/).map((r) => r.getAttribute('data-testid'))).toEqual(['option-command-cmd6'])
    await user.clear(filter)
    await user.type(filter, 'cmd8')
    expect(screen.getAllByTestId(/^option-command-/)).toHaveLength(1)
    await user.clear(filter)
    await user.type(filter, 'zzz')
    expect(screen.getByText('No matching commands')).toBeInTheDocument()
  })
})

describe('SettingsControls with a choice of agents', () => {
  const claude = mockAgent({ id: 'claude-code', label: 'Claude Code', models: [{ id: 'opus', label: 'Opus', default: true }] })
  const bare = mockAgent({ id: 'opencode', label: 'OpenCode', models: [], allow_custom_model: false })
  const list = [mockAgent(), claude, bare]

  function Agents({ layout, agents = list, onAgent }: { layout?: 'inline' | 'stacked'; agents?: AgentInfo[]; onAgent?: (id: string) => void }) {
    const [id, setId] = useState(agents[0]!.id)
    const agent = agents.find((a) => a.id === id)!
    const [sel, setSel] = useState<Selection>(resolveDefaults(agent, []))
    const pick = (next: string): void => {
      onAgent?.(next)
      setId(next)
      setSel(resolveDefaults(agents.find((a) => a.id === next)!, []))
    }
    return <SettingsControls agent={agent} agents={{ nodeId: 'n1', list: agents, onChange: pick }} value={sel} onChange={setSel} customKey={`n:${id}`} idPrefix="option" layout={layout} />
  }

  it('lists the agents as logos next to the models, names them for screen readers, and swaps the right side in place', async () => {
    const user = userEvent.setup()
    render(<Agents />)
    const trigger = screen.getByTestId('option-model')
    expect(trigger).toHaveAccessibleName('Agent: Mock, Model: Mock Large, Thinking: high')
    await user.click(trigger)
    const rail = within(screen.getByRole('radiogroup', { name: 'Agent' }))
    expect(rail.getAllByRole('radio').map((r) => r.textContent)).toEqual(['MMock', 'Claude Code', 'OpenCode'])
    expect(rail.getByRole('radio', { name: 'Claude Code' }).querySelector('svg path')).not.toBeNull()

    await user.click(rail.getByRole('radio', { name: 'Claude Code' }))
    expect(rail.getByRole('radio', { name: 'Claude Code' })).toBeChecked()
    expect(screen.getByTestId('option-agent-panel')).toHaveTextContent('Claude Code')
    // 只有一个模型也列出来；它没有思考等级，滑块不在
    expect(screen.getByTestId('option-model-opus')).toHaveAttribute('aria-checked', 'true')
    expect(screen.queryByTestId('option-thinking-slider')).toBeNull()

    await user.click(rail.getByRole('radio', { name: 'OpenCode' }))
    expect(screen.getByTestId('option-agent-panel')).toHaveTextContent('does not report a model list')
    expect(trigger).toHaveTextContent('OpenCode')
  })

  it('moves through the agents with the arrow keys without switching, and switches with Enter', async () => {
    const user = userEvent.setup()
    const onAgent = vi.fn()
    render(<Agents onAgent={onAgent} />)
    await user.click(screen.getByTestId('option-model'))
    act(() => screen.getByTestId('option-agent-mock').focus())
    await user.keyboard('{ArrowDown}')
    expect(screen.getByTestId('option-agent-claude-code')).toHaveFocus()
    expect(onAgent).not.toHaveBeenCalled()
    await user.keyboard('{Enter}')
    expect(onAgent).toHaveBeenCalledExactlyOnceWith('claude-code')
    expect(screen.getByTestId('option-agent-claude-code')).toHaveFocus()
  })

  it('stacked: switching the agent keeps the popover open, picking a model closes it, and the slider stays in the sheet', async () => {
    const user = userEvent.setup()
    render(<Agents layout="stacked" />)
    await user.click(screen.getByTestId('option-model'))
    const popover = screen.getByTestId('option-model-popover')
    expect(within(popover).queryByTestId('option-thinking-slider')).toBeNull()
    await user.click(screen.getByTestId('option-agent-claude-code'))
    expect(popover).toBeInTheDocument()
    await user.click(screen.getByTestId('option-model-opus'))
    expect(screen.queryByTestId('option-model-popover')).toBeNull()
    expect(screen.getByTestId('option-model')).toHaveAttribute('data-agent', 'claude-code')
  })

  it('shows how much of each account is used: a mark under every logo that has a number, the windows in text next to the models', async () => {
    const user = userEvent.setup()
    const resets_at_ms = Date.now() + 3_600_000
    const usage = [
      { id: 'mock', updated_at_ms: 1, limits: [{ window_minutes: 300, used_percent: 19, resets_at_ms }, { window_minutes: 10_080, used_percent: 55, resets_at_ms }] },
      { id: 'claude-code', updated_at_ms: 1, limits: [{ window_minutes: 10_080, used_percent: 93, resets_at_ms }] },
    ]
    useNodes.setState({ byId: { n1: nodeEntry({ id: 'n1', agents: list, usage }) }, order: ['n1'] })
    render(<Agents />)
    await user.click(screen.getByTestId('option-model'))
    // 短线是用得最多的那个窗口；没有数据的 agent 没有短线，不画成 0%
    expect(within(screen.getByTestId('option-agent-mock')).getByTestId('usage-tick')).toHaveAttribute('data-percent', '55')
    expect(within(screen.getByTestId('option-agent-claude-code')).getByTestId('usage-tick')).toHaveAttribute('data-percent', '93')
    expect(within(screen.getByTestId('option-agent-opencode')).queryByTestId('usage-tick')).toBeNull()
    expect(screen.getByRole('radio', { name: /^Claude Code.*Weekly limit 93% · resets/ })).toBeInTheDocument()
    expect(screen.getByTestId('option-agent-usage')).toHaveTextContent('5-hour limit 19%Weekly limit 55%')

    await user.click(screen.getByTestId('option-agent-claude-code'))
    expect(screen.getByTestId('option-agent-usage')).toHaveTextContent(/^Weekly limit 93% · resets/)
    await user.click(screen.getByTestId('option-agent-opencode'))
    expect(screen.queryByTestId('option-agent-usage')).toBeNull()
    act(() => useNodes.setState({ byId: {}, order: [] }))
  })

  it('has no agent column when there is only one agent to pick', async () => {
    const user = userEvent.setup()
    render(<Agents agents={[mockAgent()]} />)
    await user.click(screen.getByTestId('option-model'))
    expect(screen.queryByTestId('option-agents')).toBeNull()
    expect(screen.getByTestId('option-model')).not.toHaveAttribute('data-agent')
  })
})
