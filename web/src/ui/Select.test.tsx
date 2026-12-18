import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createRef, useImperativeHandle, useState } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { chooseOption, groupsOf, openSelect, optionsOf, waitForOption } from '@/test/select'
import { Field } from './Field'
import { plainText, Select, SelectGroup, SelectOption } from './Select'

describe('plainText', () => {
  it('flattens strings, numbers, arrays, fragments and element children without adding separators', () => {
    expect(plainText(['Model ', 4, <><span key="nested">mini <strong>{['v', 2]}</strong></span></>, null, false, undefined, <span key="empty" />])).toBe('Model 4mini v2')
    expect(plainText(0)).toBe('0')
    expect(plainText(true)).toBe('')
  })
})

function Controlled({ initial = '', onChange, placeholder }: { initial?: string; onChange?: (v: string) => void; placeholder?: string }) {
  const [value, setValue] = useState(initial)
  return (
    <Select
      value={value}
      onValueChange={(v) => {
        setValue(v)
        onChange?.(v)
      }}
      placeholder={placeholder}
      aria-label="Project"
      data-testid="sel"
    >
      {placeholder === undefined ? <SelectOption value="">All projects</SelectOption> : null}
      <SelectGroup label="Work">
        <SelectOption value="api" description="The public API">
          api
        </SelectOption>
        <SelectOption value="web" disabled>
          web
        </SelectOption>
      </SelectGroup>
    </Select>
  )
}

function verifyStableRef(): void {
  const ref = vi.fn()
  function Example({ value }: { value: string }) {
    return <Select ref={ref} value={value} onValueChange={() => {}} aria-label="Project">
      <SelectOption value="api">api</SelectOption>
      <SelectOption value="web">web</SelectOption>
    </Select>
  }
  const { rerender, unmount } = render(<Example value="api" />)
  const control = screen.getByRole('combobox', { name: 'Project' })
  expect(ref).toHaveBeenCalledExactlyOnceWith(control)
  rerender(<Example value="api" />)
  rerender(<Example value="web" />)
  expect(ref).toHaveBeenCalledExactlyOnceWith(control)
  unmount()
  expect(ref).toHaveBeenCalledTimes(2)
  expect(ref).toHaveBeenLastCalledWith(null)
}

describe('Select', () => {
  it('keeps the caller ref attached across re-renders', verifyStableRef)
  it('is a labelled combobox that shows the chosen option and exposes the value for tests', () => {
    render(<Controlled initial="api" />)
    const trigger = screen.getByRole('combobox', { name: 'Project' })
    expect(trigger).toHaveTextContent('api')
    // 触发器上只有选项的文字，不带小字说明
    expect(trigger).not.toHaveTextContent('The public API')
    expect(trigger).toHaveAttribute('data-value', 'api')
  })

  it('takes "" as an ordinary value: the "All" option shows and is reported back as ""', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Controlled initial="api" onChange={onChange} />)
    const trigger = screen.getByTestId('sel')
    await chooseOption(user, trigger, 'All projects')
    expect(onChange).toHaveBeenLastCalledWith('')
    expect(trigger).toHaveTextContent('All projects')
    expect(trigger).toHaveAttribute('data-value', '')
    await chooseOption(user, trigger, 'api')
    expect(onChange).toHaveBeenLastCalledWith('api')
  })

  it('with a placeholder, "" means nothing chosen yet', () => {
    render(<Controlled placeholder="Pick a project" />)
    const trigger = screen.getByTestId('sel')
    expect(trigger).toHaveTextContent('Pick a project')
    expect(trigger).toHaveAttribute('data-placeholder')
  })

  it('lists groups, descriptions and disabled options; a disabled option cannot be picked', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Controlled initial="api" onChange={onChange} />)
    const trigger = screen.getByTestId('sel')
    expect(await optionsOf(user, trigger)).toEqual([
      { value: '', label: 'All projects', disabled: false },
      { value: 'api', label: 'api', disabled: false },
      { value: 'web', label: 'web', disabled: true },
    ])
    const list = await openSelect(user, trigger)
    expect(within(list).getByRole('group', { name: 'Work' })).toBeInTheDocument()
    expect(within(list).getByRole('option', { name: 'api' })).toHaveAttribute('aria-selected', 'true')
    expect(within(list).getByText('The public API')).toBeInTheDocument()
    await user.click(within(list).getByRole('option', { name: 'web' }))
    expect(onChange).not.toHaveBeenCalled()
  })

  it('works from the keyboard: Enter opens, arrows move, Enter picks, focus goes back to the trigger', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Controlled initial="" onChange={onChange} />)
    const trigger = screen.getByTestId('sel')
    trigger.focus()
    await user.keyboard('{Enter}')
    expect(await screen.findByRole('listbox')).toBeInTheDocument()
    await user.keyboard('{ArrowDown}{Enter}')
    expect(onChange).toHaveBeenLastCalledWith('api')
    expect(trigger).toHaveFocus()
  })

  it('joins the Field: label, and the shown hint or error in aria-describedby', () => {
    render(
      <Field label="Level" htmlFor="lvl" error="Pick one">
        <Select id="lvl" value="" onValueChange={() => {}} aria-invalid aria-describedby="own">
          <SelectOption value="">—</SelectOption>
        </Select>
      </Field>,
    )
    const trigger = screen.getByRole('combobox', { name: 'Level' })
    expect(trigger).toHaveAttribute('aria-describedby', 'own lvl-error')
    expect(trigger).toHaveAttribute('aria-invalid', 'true')
  })

  it('submits with its form under `name`, with "" as itself (not the internal stand-in)', () => {
    const { container } = render(
      <form>
        <Select name="project" value="" onValueChange={() => {}} aria-label="Project">
          <SelectOption value="">All</SelectOption>
        </Select>
      </form>,
    )
    const form = container.querySelector('form')!
    expect(new FormData(form).getAll('project')).toEqual([''])
  })

  it('a caller width replaces the default full width (cn merges the classes)', () => {
    render(
      <Select value="" onValueChange={() => {}} aria-label="x" className="w-auto" data-testid="sel">
        <SelectOption value="">x</SelectOption>
      </Select>,
    )
    expect(screen.getByTestId('sel')).toHaveClass('w-auto')
    expect(screen.getByTestId('sel')).not.toHaveClass('w-full')
  })

  it('opened with the pointer the chosen item shows only the highlight; a key in the list brings the focus ring back', async () => {
    const user = userEvent.setup()
    render(<Controlled />)
    const list = await openSelect(user, screen.getByTestId('sel'))
    expect(list.closest('[data-via]')).toHaveAttribute('data-via', 'pointer')
    await user.keyboard('{ArrowDown}')
    expect(list.closest('[data-via]')).toHaveAttribute('data-via', 'keyboard')
    await user.keyboard('{Escape}')
    screen.getByTestId('sel').focus()
    await user.keyboard('{Enter}')
    expect((await screen.findByRole('listbox')).closest('[data-via]')).toHaveAttribute('data-via', 'keyboard')
  })
})

describe('Select with a coarse pointer', () => {
  beforeEach(() => {
    const matchMedia = window.matchMedia
    vi.spyOn(window, 'matchMedia').mockImplementation((query) => ({
      ...matchMedia(query),
      matches: query === '(pointer: coarse)' || matchMedia(query).matches,
    }))
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('keeps the caller ref attached across re-renders', verifyStableRef)

  it('renders native options and labelled optgroups with plain text, without descriptions', async () => {
    const user = userEvent.setup()
    render(
      <Select value="api" onValueChange={() => {}} aria-label="Project" data-testid="sel">
        <SelectGroup><SelectOption value="">All</SelectOption></SelectGroup>
        <SelectGroup label={<><span>Work</span> {2}</>}>
          <SelectOption value="api" testId="api-option" description="The public API"><span>api <strong>{['v', 2]}</strong></span></SelectOption>
          <SelectOption value="web" disabled>web</SelectOption>
        </SelectGroup>
      </Select>,
    )
    const select = screen.getByRole('combobox', { name: 'Project' })
    expect(select).toBeInstanceOf(HTMLSelectElement)
    expect(screen.getByTestId('api-option')).toHaveTextContent('api v2')
    expect(screen.getByTestId('api-option').children).toHaveLength(0)
    expect(screen.queryByText('The public API')).not.toBeInTheDocument()
    expect(select.querySelectorAll('optgroup')).toHaveLength(1)
    expect(await groupsOf(user, select)).toEqual([['Work 2', ['api v2', 'web']]])
    expect(await optionsOf(user, select)).toEqual([
      { value: '', label: 'All', disabled: false },
      { value: 'api', label: 'api v2', disabled: false },
      { value: 'web', label: 'web', disabled: true },
    ])
    expect(await waitForOption(user, select, 'api v2')).toEqual({ value: 'api', label: 'api v2', disabled: false })
  })

  it('round-trips the real empty value and data-value, and cannot pick a disabled option', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<Controlled initial="api" onChange={onChange} />)
    const select = screen.getByTestId('sel')
    await chooseOption(user, select, 'web')
    expect(onChange).not.toHaveBeenCalled()
    expect(select).toHaveValue('api')
    await chooseOption(user, select, 'All projects')
    expect(onChange).toHaveBeenLastCalledWith('')
    expect(select).toHaveValue('')
    expect(select).toHaveAttribute('data-value', '')
    await chooseOption(user, select, 'api')
    expect(onChange).toHaveBeenLastCalledWith('api')
    expect(select).toHaveValue('api')
    expect(select).toHaveAttribute('data-value', 'api')
  })

  it('shows a hidden disabled plain-text placeholder for an empty value', async () => {
    const user = userEvent.setup()
    render(
      <Select value="" onValueChange={() => {}} placeholder={<span>Pick <strong>a project</strong></span>} aria-label="Project">
        <SelectOption value="api">api</SelectOption>
      </Select>,
    )
    const select = screen.getByRole('combobox', { name: 'Project' })
    expect(select).toHaveValue('')
    expect(select).toHaveAttribute('data-placeholder')
    expect(select).toHaveClass('data-[placeholder]:text-fg-subtle')
    const placeholder = select.querySelector('option')!
    expect(placeholder).toHaveTextContent('Pick a project')
    expect(placeholder).toHaveAttribute('disabled')
    expect(placeholder).toHaveAttribute('hidden')
    expect(placeholder).toHaveProperty('selected', true)
    expect(await optionsOf(user, select)).toEqual([{ value: 'api', label: 'api', disabled: false }])
  })

  it('keeps an empty value empty when a placeholder is removed with unchanged children', () => {
    const options = <SelectOption value="api">api</SelectOption>
    const { rerender } = render(<Select value="" onValueChange={() => {}} placeholder="Pick" aria-label="Project">{options}</Select>)
    const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Project' })
    rerender(<Select value="" onValueChange={() => {}} aria-label="Project">{options}</Select>)
    expect(select).toHaveValue('')
    expect(select.selectedOptions[0]).toBeEmptyDOMElement()
    rerender(<Select value="" onValueChange={() => {}} placeholder="Pick again" aria-label="Project">{options}</Select>)
    expect(select).toHaveValue('')
    expect(select.selectedOptions[0]).toHaveTextContent('Pick again')
    expect(select.querySelector('[data-missing-value]')).toBeNull()
  })

  it('shows empty for stale values, recovers when options load, and handles removed options and changed values', () => {
    function Example({ value, loaded }: { value: string; loaded: boolean }) {
      return <Select value={value} onValueChange={() => {}} aria-label="Project">
        <SelectOption value="first">First</SelectOption>
        {loaded ? <SelectOption value="late">Loaded</SelectOption> : null}
      </Select>
    }
    const { rerender } = render(<Example value="late" loaded={false} />)
    const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Project' })
    const expectEmpty = (value: string) => {
      expect(select).toHaveValue(value)
      expect(select).toHaveAttribute('data-value', value)
      expect(select.selectedOptions[0]).toBeEmptyDOMElement()
      expect(select.selectedOptions[0]).toHaveAttribute('hidden')
      expect(select.selectedOptions[0]).toBeDisabled()
    }
    expectEmpty('late')
    rerender(<Example value="late" loaded />)
    expect(select.selectedOptions[0]).toHaveTextContent('Loaded')
    expect(select.querySelector('[data-missing-value]')).toBeNull()
    rerender(<Example value="late" loaded={false} />)
    expectEmpty('late')
    rerender(<Example value="other" loaded={false} />)
    expectEmpty('other')
    rerender(<Example value="" loaded={false} />)
    expectEmpty('')
    rerender(<Example value="first" loaded={false} />)
    expect(select.selectedOptions[0]).toHaveTextContent('First')
    expect(select.querySelector('[data-missing-value]')).toBeNull()
  })

  it('submits name once through a hidden input, including the empty string', async () => {
    const user = userEvent.setup()
    function Form() {
      const [value, setValue] = useState('api')
      return <form data-testid="form">
        <Select name="project" value={value} onValueChange={setValue} aria-label="Project">
          <SelectOption value="">All</SelectOption>
          <SelectOption value="api">api</SelectOption>
        </Select>
      </form>
    }
    render(<Form />)
    const form = screen.getByTestId<HTMLFormElement>('form')
    const select = screen.getByRole('combobox', { name: 'Project' })
    expect(select).not.toHaveAttribute('name')
    expect(form.querySelectorAll('input[type="hidden"][name="project"]')).toHaveLength(1)
    expect(new FormData(form).getAll('project')).toEqual(['api'])
    await chooseOption(user, select, '')
    expect(new FormData(form).getAll('project')).toEqual([''])
  })

  it.each([
    { label: 'placeholder', value: '', placeholder: 'Pick', disabled: false, optionDisabled: false },
    { label: 'disabled select', value: 'api', placeholder: undefined, disabled: true, optionDisabled: false },
    { label: 'disabled option', value: 'api', placeholder: undefined, disabled: false, optionDisabled: true },
    { label: 'disabled empty option', value: '', placeholder: undefined, disabled: false, optionDisabled: true },
    { label: 'missing value', value: 'missing', placeholder: undefined, disabled: false, optionDisabled: false },
  ])('submits the controlled value with a $label', ({ value, placeholder, disabled, optionDisabled }) => {
    const { container } = render(<form>
      <Select name="project" value={value} placeholder={placeholder} disabled={disabled} onValueChange={() => {}} aria-label="Project">
        <SelectOption value={value === 'missing' ? 'api' : value} disabled={optionDisabled}>Project</SelectOption>
      </Select>
    </form>)
    expect(new FormData(container.querySelector('form')!).getAll('project')).toEqual([value])
  })

  it('resyncs the controlled value when a child independently removes, adds or changes options', async () => {
    const optionsRef = createRef<{ show: (shown: boolean) => void; changeValue: (value: string) => void }>()
    function Options() {
      const [shown, show] = useState(true)
      const [value, changeValue] = useState('api')
      useImperativeHandle(optionsRef, () => ({ show, changeValue }), [])
      return <>
        <SelectOption value="first">First</SelectOption>
        {shown ? <SelectOption value={value}>API</SelectOption> : null}
      </>
    }
    const onChange = vi.fn()
    render(<Select value="api" onValueChange={onChange} aria-label="Project"><Options /></Select>)
    const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Project' })
    const expectChosen = () => {
      expect(select).toHaveValue('api')
      expect(select.selectedOptions[0]).toHaveTextContent('API')
      expect(select.querySelector('[data-missing-value]')).toBeNull()
    }
    const expectEmpty = () => {
      expect(select).toHaveValue('api')
      expect(select.selectedOptions[0]).toBeEmptyDOMElement()
      expect(select.selectedOptions[0]).toHaveAttribute('hidden')
    }
    expectChosen()
    act(() => optionsRef.current!.show(false))
    await waitFor(expectEmpty)
    act(() => optionsRef.current!.show(true))
    await waitFor(expectChosen)
    act(() => optionsRef.current!.changeValue('renamed'))
    await waitFor(expectEmpty)
    act(() => optionsRef.current!.changeValue('api'))
    await waitFor(expectChosen)
    expect(onChange).not.toHaveBeenCalled()
  })

  it('merges Field descriptions and forwards id, invalid, title, blur, ref and disabled', async () => {
    const user = userEvent.setup()
    const ref = createRef<HTMLButtonElement | HTMLSelectElement>()
    const onBlur = vi.fn()
    const { rerender } = render(
      <Field label="Level" htmlFor="lvl" error="Pick one">
        <Select ref={ref} id="lvl" value="" onValueChange={() => {}} aria-invalid aria-describedby="own" title="Level choice" onBlur={onBlur}>
          <SelectOption value="">—</SelectOption>
        </Select>
      </Field>,
    )
    const select = screen.getByRole('combobox', { name: 'Level' })
    expect(ref.current).toBe(select)
    expect(select).toHaveAttribute('id', 'lvl')
    expect(select).toHaveAttribute('title', 'Level choice')
    expect(select).toHaveAttribute('aria-describedby', 'own lvl-error')
    expect(select).toHaveAttribute('aria-invalid', 'true')
    select.focus()
    await user.tab()
    expect(onBlur).toHaveBeenCalledOnce()
    rerender(<Select value="" onValueChange={() => {}} disabled aria-label="Level"><SelectOption value="">—</SelectOption></Select>)
    expect(screen.getByRole('combobox', { name: 'Level' })).toBeDisabled()
  })

  it('keeps layout classes on the wrapper and the native control at text-base', () => {
    render(<Select value="" onValueChange={() => {}} className="mt-1 h-12 w-auto max-w-48 flex-1 border-0 bg-surface px-2 text-xs" aria-label="Project">
      <SelectOption value="">All</SelectOption>
    </Select>)
    const select = screen.getByRole('combobox', { name: 'Project' })
    expect(select.parentElement).toHaveClass('mt-1', 'h-12', 'w-auto', 'max-w-48', 'flex-1')
    expect(select.parentElement).not.toHaveClass('w-full', 'h-11', 'border-0', 'px-2')
    expect(select).toHaveClass('h-full', 'appearance-none', 'text-base', 'bg-surface', 'border-0', 'px-2', 'text-fg', 'pointer-coarse:text-[max(1rem,16px)]')
    expect(select).not.toHaveClass('mt-1', 'text-xs', 'text-sm')
    expect(select).toHaveClass('peer')
    expect(select.parentElement?.querySelector('svg')?.parentElement).toHaveClass('pointer-events-none', 'text-fg-subtle', 'px-2', 'peer-disabled:opacity-60')
  })

  it.each([
    [['col-span-2', 'col-start-2', 'row-span-2', 'row-start-3', 'justify-self-end', 'self-center', 'order-2', 'absolute', 'inset-x-2', 'top-4', '-right-2', 'bottom-1', 'left-3', 'z-10', 'md:col-span-3']],
    [['place-self-end', 'size-12', 'relative']],
  ])('puts grid placement, size and positioning classes on the outer wrapper: %j', (layout) => {
    const appearance = ['inset-shadow-sm', 'inset-ring-2', 'hover:inset-shadow-md']
    render(<Select value="api" onValueChange={() => {}} className={[...layout, ...appearance].join(' ')} aria-label="Project"><SelectOption value="api">api</SelectOption></Select>)
    const select = screen.getByRole('combobox', { name: 'Project' })
    expect(select.parentElement).toHaveClass(...layout)
    for (const token of layout) expect(select).not.toHaveClass(token)
    expect(select).toHaveClass(...appearance)
    for (const token of appearance) expect(select.parentElement).not.toHaveClass(token)
  })
})
