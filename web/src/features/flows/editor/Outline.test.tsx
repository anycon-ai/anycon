import { useState } from 'react'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, it } from 'vitest'
import type { Flow, FlowIssue, FlowNode } from '@/protocol'
import { Outline } from './Outline'
import { chooseOption } from '@/test/select'

const step = (id: string, title = id): FlowNode => ({ kind: 'agent', id, title, role: 'writer', prompt: 'Write' })
const button = (name: string | RegExp) => screen.getByRole('button', { name })
const card = (title: string) => button('Agent step: ' + title)
const order = () => screen.getAllByRole('button', { name: /^Agent step/ }).map(b => b.textContent)
const groups = () => screen.getAllByRole('group').map(g => g.getAttribute('aria-label')).filter(Boolean)

function Editable({ body, issues = [], warnings = [], locked = false }: { body: FlowNode[]; issues?: FlowIssue[]; warnings?: FlowIssue[]; locked?: boolean }) {
  const [flow, change] = useState<Flow>({ name: 'Example', format: 1, roles: { writer: {} }, body })
  return <>
    <Outline flow={flow} change={change} locked={locked} online node="n" issues={issues} warnings={warnings} fresh={false} />
    <output data-testid="definition">{JSON.stringify(flow.body)}</output>
  </>
}
const saved = () => JSON.parse(screen.getByTestId('definition').textContent ?? '[]') as FlowNode[]

async function action(row: string, name: string, index = 0) {
  const user = userEvent.setup()
  await user.click(screen.getAllByRole('button', { name: 'Actions for ' + row })[index]!)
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
  expect(groups()).toEqual(['First', 'Second', 'If Not set', 'Otherwise'])
  // 分支的名字和条件就在那一行下面展开。
  fireEvent.click(button(/^If Not set/))
  expect(screen.getByLabelText('Branch name 3')).toHaveValue('')
  expect(button('Add comparison')).toBeVisible()
  fireEvent.change(screen.getByLabelText('Branch name 3'), { target: { value: 'Third' } })
  expect(screen.getByLabelText('Branch name 3')).toHaveValue('Third')
  await action('Second', 'Move branch up')
  expect(order()[0]).toContain('beta')
  expect(groups()).toEqual(['Second', 'First', 'Third', 'Otherwise'])
  expect(screen.queryByLabelText(/Branch name/)).toBeNull()
  await action('Second', 'Move branch down')
  expect(order()[0]).toContain('alpha')
  await action('First', 'Delete branch')
  await confirm()
  expect(groups()).toEqual(['Second', 'Third', 'Otherwise'])
  expect(order()).toHaveLength(2)
  await action('Otherwise', 'Clear')
  await confirm()
  expect(order()).toEqual([expect.stringContaining('beta')])
  expect(screen.getByText('Otherwise')).toBeVisible()
})

it('duplicates a row below itself and opens the copy, then lists its consumers when deleting the original', async () => {
  render(<Editable body={[
    { kind: 'agent', role: 'writer', prompt: 'Plan', id: 'plan', title: 'Plan', outputs: { n: { type: 'number' } } },
    { kind: 'agent', role: 'writer', prompt: 'Build', id: 'build', title: 'Implementation', inputs: [{ ref: { step: 'plan', field: 'n' } }] },
  ]} />)
  await action('Plan', 'Duplicate')
  expect(order()).toEqual([expect.stringContaining('Plan'), expect.stringContaining('Plan'), expect.stringContaining('Implementation')])
  const copy = screen.getAllByRole('button', { name: 'Agent step: Plan' })[1]!
  expect(copy).toHaveAttribute('aria-expanded', 'true')
  expect(screen.getByLabelText('Identifier')).toHaveValue('plan_2')
  await action('Plan', 'Delete')
  expect(await screen.findByRole('dialog')).toHaveTextContent('Used by Implementation')
  await confirm()
  expect(saved().map(s => s.kind === 'agent' && s.id)).toEqual(['plan_2', 'build'])
})

it('moves between rows with arrows, opens the form with Enter and deletes from the keyboard', async () => {
  const user = userEvent.setup()
  render(<Editable body={[step('one'), step('two')]} />)
  const one = card('one')
  const two = card('two')
  one.focus()
  await user.keyboard('{ArrowDown}')
  await waitFor(() => expect(two).toHaveFocus())
  await user.keyboard('{ArrowUp}')
  await waitFor(() => expect(one).toHaveFocus())
  expect(one).toHaveAttribute('aria-expanded', 'false')
  await user.keyboard('{Enter}')
  expect(one).toHaveAttribute('aria-expanded', 'true')
  expect(one).toHaveAttribute('aria-controls', screen.getByRole('group', { name: 'one' }).id)
  await waitFor(() => expect(screen.getByLabelText('Step title')).toHaveFocus())
  expect(screen.getByLabelText('Step title')).toHaveValue('one')
  one.focus()
  await user.keyboard('{Delete}')
  await confirm()
  expect(order()).toEqual([expect.stringContaining('two')])
})

it('opens one card at a time and collapses with the button, a second click or Escape, returning focus to the row', async () => {
  const user = userEvent.setup()
  render(<Editable body={[step('one'), step('two')]} />)
  await user.click(card('one'))
  await user.click(card('two'))
  expect(card('one')).toHaveAttribute('aria-expanded', 'false')
  expect(screen.getAllByLabelText('Step title')).toHaveLength(1)
  await user.click(button('Collapse'))
  expect(card('two')).toHaveAttribute('aria-expanded', 'false')
  await waitFor(() => expect(card('two')).toHaveFocus())
  await user.click(card('two'))
  await user.click(card('two'))
  expect(screen.queryByLabelText('Step title')).toBeNull()
  await user.click(card('one'))
  await user.click(screen.getByLabelText('Instructions'))
  await user.keyboard('{Escape}')
  expect(screen.queryByLabelText('Instructions')).toBeNull()
  await waitFor(() => expect(card('one')).toHaveFocus())
})

it('tracks the moved row even if the draft has duplicate IDs, keeping it open', async () => {
  render(<Editable body={[step('same', 'Earlier'), step('same', 'Later'), step('other')]} />)
  fireEvent.click(card('Later'))
  fireEvent.keyDown(card('Later'), { key: 'ArrowDown', altKey: true })
  expect(order()[2]).toContain('Later')
  const moved = card('Later')
  expect(moved).toHaveAttribute('aria-expanded', 'true')
  expect(screen.getByLabelText('Step title')).toHaveValue('Later')
  await waitFor(() => expect(moved).toHaveFocus())
})

it('inserts between steps from the line and names untitled steps by kind, not by ID', async () => {
  const user = userEvent.setup()
  render(<Editable body={[step('one'), { kind: 'check', id: 'test', name: 'test' }]} />)
  await user.click(button('Add a step after one'))
  await user.click(await screen.findByRole('menuitem', { name: 'Wait for a person' }))
  expect(saved().map(s => s.kind)).toEqual(['agent', 'gate', 'check'])
  const gate = button('Wait for a person')
  expect(gate).toHaveAttribute('aria-expanded', 'true')
  expect(gate).not.toHaveTextContent('gate')
  expect(button('Check')).toHaveTextContent('test')
  expect(screen.getByRole('button', { name: 'Add a step after Wait for a person' })).toBeEnabled()
  // 角色没有显示名时写「角色 n」，不写内部的标识符。
  expect(card('one')).toHaveTextContent('Role 1')
  expect(card('one')).not.toHaveTextContent('writer')
})

it('edits loop and map parameters in the header sentence and the condition right below it', async () => {
  render(<Editable body={[
    { kind: 'agent', id: 'plan', role: 'writer', prompt: 'Plan', outputs: { tasks: { type: 'list', fields: ['title'], max_items: 7 } } },
    { kind: 'map', id: 'each', max: 1, over: { step: '', field: '' }, body: [
      { kind: 'loop', id: 'again', max: 3, until: { all: [] }, body: [step('work')] },
    ] },
  ]} />)
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'List' }), JSON.stringify(['plan', 'tasks']))
  expect(saved()[1]).toMatchObject({ over: { step: 'plan', field: 'tasks' }, max: 7 })
  fireEvent.change(screen.getByRole('spinbutton', { name: 'Maximum items' }), { target: { value: '9' } })
  fireEvent.change(screen.getByRole('spinbutton', { name: 'Maximum rounds' }), { target: { value: '5' } })
  expect(saved()[1]).toMatchObject({ max: 9, body: [{ max: 5 }] })
  const until = button('Not set')
  fireEvent.click(until)
  expect(until).toHaveAttribute('aria-expanded', 'true')
  expect(button(/^Loop/)).toHaveAttribute('aria-expanded', 'true')
  expect(within(screen.getByRole('group', { name: 'Loop' })).getByRole('button', { name: 'Add comparison' })).toBeVisible()
})

it('tells missing required values apart from wrong ones', () => {
  const body: FlowNode[] = [{ kind: 'agent', id: 'empty', title: 'Empty', role: 'writer', prompt: '' }, step('long'), step('noted')]
  const issues: FlowIssue[] = [{ node: 'empty', field: 'prompt', code: 'field' }, { node: 'long', field: 'prompt', code: 'field' }]
  const warnings: FlowIssue[] = [{ node: 'noted', field: 'title', code: 'field' }]
  render(<Editable body={body} issues={[...issues, ...warnings]} warnings={warnings} />)
  expect(card('Empty')).toHaveTextContent('To fill in · No instructions yet')
  expect(card('Empty')).not.toHaveTextContent('Needs changes')
  expect(card('long')).toHaveTextContent('Needs changes')
  expect(card('noted')).toHaveTextContent('Warning')
  fireEvent.click(card('Empty'))
  expect(screen.getByLabelText('Instructions')).toHaveAttribute('aria-invalid', 'false')
  expect(screen.getByText('No instructions yet')).toBeVisible()
  fireEvent.click(card('long'))
  expect(screen.getByLabelText('Instructions')).toHaveAttribute('aria-invalid', 'true')
  expect(screen.getByText(/Check the required/)).toBeVisible()
})

it('opens cards read-only without editing controls', () => {
  render(<Editable locked body={[step('one'), { kind: 'loop', id: 'l', max: 3, until: { all: [] }, body: [step('two')] }]} />)
  expect(screen.queryByRole('button', { name: /^Actions for/ })).toBeNull()
  expect(screen.queryByRole('button', { name: /Add step|Add a step after/ })).toBeNull()
  fireEvent.click(card('one'))
  expect(screen.getByLabelText('Instructions')).toBeDisabled()
  expect(screen.getByRole('spinbutton', { name: 'Maximum rounds' })).toBeDisabled()
})

it('shows the step count only near the limit and disables adding at 64 steps, counting nested contents', async () => {
  const { unmount } = render(<Editable body={[step('a')]} />)
  expect(screen.queryByText(/of 64 steps/)).toBeNull()
  unmount()
  render(<Editable body={[{ kind: 'loop', id: 'l', max: 3, until: { all: [] }, body: Array.from({ length: 63 }, (_, i) => step('s' + i)) }]} />)
  expect(screen.getByText('64 of 64 steps')).toBeVisible()
  expect(screen.getByText(/up to 64 steps/)).toBeVisible()
  const add = screen.getAllByRole('button', { name: 'Add step' })
  expect(add).toHaveLength(2)
  for (const b of [...add, ...screen.getAllByRole('button', { name: /^Add a step after/ })]) expect(b).toBeDisabled()
  await userEvent.setup().click(button('Actions for Loop'))
  expect(await screen.findByRole('menuitem', { name: 'Add below' })).toHaveAttribute('aria-disabled', 'true')
  expect(screen.getByRole('menuitem', { name: 'Duplicate' })).toHaveAttribute('aria-disabled', 'true')
})
