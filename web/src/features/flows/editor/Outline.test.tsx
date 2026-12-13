import { useState } from 'react'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, it } from 'vitest'
import type { Flow, FlowNode } from '@/protocol'
import { Outline } from './Outline'

const step = (id: string, title = id): FlowNode => ({ kind: 'agent', id, title, role: 'writer', prompt: 'Write' })
const button = (name: string | RegExp) => screen.getByRole('button', { name })
const order = () => screen.getAllByRole('button', { name: /^Agent step/ }).map(b => b.textContent)

function Editable({ body }: { body: FlowNode[] }) {
  const [flow, change] = useState<Flow>({ name: 'Example', format: 1, roles: { writer: {} }, body })
  return <Outline flow={flow} change={change} locked={false} online node="n" issues={[]} fresh={false} />
}

async function action(row: string, name: string) {
  const user = userEvent.setup()
  await user.click(button('Actions for ' + row))
  await user.click(await screen.findByRole('menuitem', { name }))
}

async function confirm() {
  const dialog = await screen.findByRole('dialog', { name: 'Delete these steps?' })
  fireEvent.click(within(dialog).getByRole('button', { name: 'Delete' }))
}

it('adds, reorders and deletes branches with their contents, and clears otherwise', async () => {
  render(<Editable body={[{ kind: 'choice', id: 'c', branches: [
    { title: 'First', when: { all: [] }, body: [step('alpha')] },
    { title: 'Second', when: { all: [] }, body: [step('beta')] },
  ], otherwise: [step('gamma')] }]} />)
  fireEvent.click(button('Add branch'))
  expect(screen.getByLabelText('Branch name 3')).toHaveValue('')
  await action('Second', 'Move branch up')
  expect(order()[0]).toContain('beta')
  expect(screen.getByLabelText('Branch name 1')).toHaveValue('Second')
  await action('Second', 'Move branch down')
  expect(order()[0]).toContain('alpha')
  await action('First', 'Delete branch')
  await confirm()
  expect(screen.queryByLabelText('Branch name 3')).toBeNull()
  expect(screen.queryByText('First')).toBeNull()
  expect(order()).toHaveLength(2)
  await action('Otherwise', 'Clear')
  await confirm()
  expect(order()).toEqual([expect.stringContaining('beta')])
  expect(screen.getByText('Otherwise')).toBeVisible()
})

it('duplicates a row below itself, then lists its consumers when deleting the original', async () => {
  render(<Editable body={[
    { kind: 'agent', role: 'writer', prompt: 'Plan', id: 'plan', outputs: { n: { type: 'number' } } },
    { kind: 'agent', role: 'writer', prompt: 'Build', id: 'build', title: 'Implementation', inputs: [{ ref: { step: 'plan', field: 'n' } }] },
  ]} />)
  await action('plan', 'Duplicate')
  expect(order()).toEqual([expect.stringContaining('plan'), expect.stringContaining('plan_2'), expect.stringContaining('Implementation')])
  expect(button(/Agent step · plan_2/)).toHaveAttribute('aria-current', 'step')
  await action('plan', 'Delete')
  expect(await screen.findByRole('dialog')).toHaveTextContent('Used by Implementation')
  await confirm()
  expect(order()).toEqual([expect.stringContaining('plan_2'), expect.stringContaining('Implementation')])
})

it('selects rows with arrows, enters the form and deletes from the keyboard', async () => {
  const user = userEvent.setup()
  render(<Editable body={[step('one'), step('two')]} />)
  const one = button(/Agent step · one/)
  const two = button(/Agent step · two/)
  one.focus()
  await user.keyboard('{ArrowDown}')
  await waitFor(() => expect(two).toHaveFocus())
  expect(two).toHaveAttribute('aria-current', 'step')
  await user.keyboard('{ArrowUp}')
  await waitFor(() => expect(one).toHaveFocus())
  expect(screen.getByLabelText('Step title')).toHaveValue('one')
  await user.keyboard('{Enter}')
  await waitFor(() => expect(screen.getByLabelText('Step title')).toHaveFocus())
  one.focus()
  await user.keyboard('{Delete}')
  await confirm()
  expect(order()).toEqual([expect.stringContaining('two')])
})

it('tracks the moved row even if the draft has duplicate IDs', async () => {
  render(<Editable body={[step('same', 'Earlier'), step('same', 'Later'), step('other')]} />)
  fireEvent.keyDown(button(/Agent step · Later/), { key: 'ArrowDown', altKey: true })
  expect(order()[2]).toContain('Later')
  const moved = button(/Agent step · Later/)
  expect(moved).toHaveAttribute('aria-current', 'step')
  expect(screen.getByLabelText('Step title')).toHaveValue('Later')
  await waitFor(() => expect(moved).toHaveFocus())
})

it('disables adding at 64 steps, counting nested contents', async () => {
  render(<Editable body={[{ kind: 'loop', id: 'l', max: 3, until: { all: [] }, body: Array.from({ length: 63 }, (_, i) => step('s' + i)) }]} />)
  expect(screen.getByText(/up to 64 steps/)).toBeVisible()
  const add = screen.getAllByRole('button', { name: 'Add step' })
  expect(add).toHaveLength(2)
  for (const b of add) expect(b).toBeDisabled()
  await userEvent.setup().click(button('Actions for l'))
  expect(await screen.findByRole('menuitem', { name: 'Add below' })).toHaveAttribute('aria-disabled', 'true')
  expect(screen.getByRole('menuitem', { name: 'Duplicate' })).toHaveAttribute('aria-disabled', 'true')
})
