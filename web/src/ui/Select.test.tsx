import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { chooseOption, openSelect, optionsOf } from '@/test/select'
import { Field } from './Field'
import { Select, SelectGroup, SelectOption } from './Select'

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

describe('Select', () => {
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
