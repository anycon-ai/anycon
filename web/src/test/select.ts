// 测试里操作 `ui/Select`（Radix Select）：点开触发器、在弹出的列表里点一项。原生 `<select>` 的 `user.selectOptions` 用不了。
import { screen, within } from '@testing-library/react'
/** `userEvent.setup()` 的实例，或者直接用 `userEvent` 的默认导出（两者的 `click` 签名不同，这里只要能点、能按键）。 */
interface User {
  click: (element: Element) => Promise<void>
  keyboard: (text: string) => Promise<unknown>
}

/** 点开下拉，返回弹出的列表（`listbox`）。 */
export async function openSelect(user: User, trigger: HTMLElement): Promise<HTMLElement> {
  await user.click(trigger)
  return screen.findByRole('listbox')
}

function findOption(list: HTMLElement, option: string | RegExp): HTMLElement | undefined {
  const items = within(list).queryAllByRole('option')
  if (typeof option === 'string') {
    const byValue = items.find((o) => o.getAttribute('data-value') === option)
    if (byValue) return byValue
  }
  return within(list).queryAllByRole('option', { name: option })[0]
}

/**
 * 在下拉里选一项：`option` 先按值（项上的 `data-value`）找，找不到再按项的文字（可访问名称，不含小字说明）找。
 * 同 `user.selectOptions`：找不到就抛错。
 */
export async function chooseOption(user: User, trigger: HTMLElement, option: string | RegExp): Promise<void> {
  const list = await openSelect(user, trigger)
  const item = findOption(list, option)
  if (!item) {
    const have = within(list)
      .queryAllByRole('option')
      .map((o) => `${o.getAttribute('data-value')} (${o.textContent ?? ''})`)
    await user.keyboard('{Escape}')
    throw new Error(`no option ${String(option)} in the list: ${have.join(', ')}`)
  }
  await user.click(item)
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
  return { value: o.getAttribute('data-value') ?? '', label: optionLabel(o), disabled: o.getAttribute('aria-disabled') === 'true' || o.hasAttribute('data-disabled') }
}

/** 下拉里的全部项（值、文字、是否禁用），读完按 Esc 关上。`label` 是项的可访问名称，不含小字说明。 */
export async function optionsOf(user: User, trigger: HTMLElement): Promise<ListedOption[]> {
  const list = await openSelect(user, trigger)
  const items = within(list)
    .queryAllByRole('option')
    .map(listed)
  await user.keyboard('{Escape}')
  return items
}

/** 下拉里的分组：`[组名, [项的文字…]]`，读完按 Esc 关上。 */
export async function groupsOf(user: User, trigger: HTMLElement): Promise<[string, string[]][]> {
  const list = await openSelect(user, trigger)
  const groups = within(list)
    .queryAllByRole('group')
    .map((g): [string, string[]] => {
      const labelId = g.getAttribute('aria-labelledby')
      const name = (labelId ? document.getElementById(labelId)?.textContent : '') ?? ''
      return [name.trim(), within(g).queryAllByRole('option').map((o) => optionLabel(o))]
    })
  await user.keyboard('{Escape}')
  return groups
}

/**
 * 点开下拉，等某一项出现（列表是异步载入的时候用），读出它再按 Esc 关上。
 * `option` 是项的文字（可访问名称）。等不到就抛错。
 */
export async function waitForOption(user: User, trigger: HTMLElement, option: string | RegExp): Promise<ListedOption> {
  const list = await openSelect(user, trigger)
  try {
    const o = await within(list).findByRole('option', { name: option })
    return listed(o)
  } finally {
    await user.keyboard('{Escape}')
  }
}
