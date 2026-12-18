// 测试里操作 `ui/Select`：Radix 点开后操作列表，原生 select 使用 user.selectOptions。
import { screen, within } from '@testing-library/react'
/** `userEvent.setup()` 的实例，或者直接用 `userEvent` 的默认导出。 */
interface User {
  click: (element: Element) => Promise<void>
  keyboard: (text: string) => Promise<unknown>
  selectOptions: (element: Element, values: HTMLElement) => Promise<unknown>
}

/** Radix 点开下拉后返回 listbox；原生直接返回 select。 */
export async function openSelect(user: User, trigger: HTMLElement): Promise<HTMLElement> {
  if (trigger instanceof HTMLSelectElement) return trigger
  await user.click(trigger)
  return screen.findByRole('listbox')
}

function findOption(list: HTMLElement, option: string | RegExp): HTMLElement | undefined {
  const items = within(list).queryAllByRole('option')
  if (typeof option === 'string') {
    const byValue = items.find((o) => optionValue(o) === option)
    if (byValue) return byValue
  }
  return within(list).queryAllByRole('option', { name: option })[0]
}

/**
 * 在下拉里选一项：`option` 先按值找，找不到再按项的文字（可访问名称，不含小字说明）找。
 * 同 `user.selectOptions`：找不到就抛错。
 */
export async function chooseOption(user: User, trigger: HTMLElement, option: string | RegExp): Promise<void> {
  const list = await openSelect(user, trigger)
  const item = findOption(list, option)
  if (!item) {
    const have = within(list)
      .queryAllByRole('option')
      .map((o) => `${optionValue(o)} (${o.textContent ?? ''})`)
    await closeSelect(user, trigger)
    throw new Error(`no option ${String(option)} in the list: ${have.join(', ')}`)
  }
  if (trigger instanceof HTMLSelectElement) await user.selectOptions(trigger, item)
  else await user.click(item)
}

async function closeSelect(user: User, trigger: HTMLElement): Promise<void> {
  if (!(trigger instanceof HTMLSelectElement)) await user.keyboard('{Escape}')
}

function optionValue(option: HTMLElement): string {
  return option instanceof HTMLOptionElement ? option.value : option.getAttribute('data-value') ?? ''
}

/** 项的文字：Radix 用 `aria-labelledby` 指向项的正文，不含小字说明。 */
function optionLabel(o: HTMLElement): string {
  const labelId = o.getAttribute('aria-labelledby')
  return ((labelId ? document.getElementById(labelId)?.textContent : o.textContent) ?? '').trim()
}

export interface ListedOption {
  value: string
  label: string
  disabled: boolean
}

function listed(o: HTMLElement): ListedOption {
  return { value: optionValue(o), label: optionLabel(o), disabled: o.matches(':disabled') || o.getAttribute('aria-disabled') === 'true' || o.hasAttribute('data-disabled') }
}

/** 下拉里的全部可见项（值、文字、是否禁用），读完关闭 Radix 列表。`label` 是可访问名称，不含小字说明。 */
export async function optionsOf(user: User, trigger: HTMLElement): Promise<ListedOption[]> {
  const list = await openSelect(user, trigger)
  const items = within(list)
    .queryAllByRole('option')
    .map(listed)
  await closeSelect(user, trigger)
  return items
}

/** 下拉里的分组：`[组名, [项的文字…]]`，读完关闭 Radix 列表。 */
export async function groupsOf(user: User, trigger: HTMLElement): Promise<[string, string[]][]> {
  const list = await openSelect(user, trigger)
  const groups = within(list)
    .queryAllByRole('group')
    .map((g): [string, string[]] => {
      const labelId = g.getAttribute('aria-labelledby')
      const name = (g instanceof HTMLOptGroupElement ? g.label : labelId ? document.getElementById(labelId)?.textContent : '') ?? ''
      return [name.trim(), within(g).queryAllByRole('option').map((o) => optionLabel(o))]
    })
  await closeSelect(user, trigger)
  return groups
}

/**
 * 等某一项出现（列表异步载入时使用），读出它再关闭 Radix 列表。
 * `option` 是项的文字（可访问名称）。等不到就抛错。
 */
export async function waitForOption(user: User, trigger: HTMLElement, option: string | RegExp): Promise<ListedOption> {
  const list = await openSelect(user, trigger)
  try {
    const o = await within(list).findByRole('option', { name: option })
    return listed(o)
  } finally {
    await closeSelect(user, trigger)
  }
}
