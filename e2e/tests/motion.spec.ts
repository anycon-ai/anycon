/**
 * 覆盖层的进出场动画（web/DESIGN.md「动效」第六类）：真实 hub + daemon + web，在真浏览器里读计算出来的动画。
 *
 *   a. 每种覆盖层打开后挂着对的进场动画（名字、时长），第 0 帧的 transform 是对的方向：
 *      菜单 / 下拉列表 / 弹出框从触发它的那一边移过来 4px，对话框（命令面板）从 0.97 放大，提示从下面 8px 上来，
 *      抽屉从左边整个宽度滑进，底部弹层从下面升起
 *   b. 关掉之后挂上退场动画（不超过 140ms），播完一两帧内从 DOM 里拿掉；连按 Esc、关了马上又开，不留半透明的残影
 *   c. `prefers-reduced-motion: reduce`：只淡入淡出，第 0 帧没有位移、缩放（transform 是 none）
 *
 * 读第 0 帧：让元素上的动画从头重播、暂停在 0 再读 transform，不靠截图的时机。约定：显式等待，没有固定睡眠。
 */
import { expect, test, type Locator, type Page } from '@playwright/test'

import { readState } from '../helpers/state.js'
import { CONNECT_TIMEOUT, nodeBase, pairNewBrowser, type PairedBrowser } from '../helpers/ui.js'

interface Enter {
  name: string
  duration: string
  /** 动画第 0 帧的 transform（`none` 或 `matrix(...)`）。 */
  from: string
}

/** 元素上的进场动画：名字、时长、第 0 帧的 transform。读完让动画直接到终态。 */
async function enterOf(el: Locator): Promise<Enter> {
  await expect(el).toBeVisible()
  return el.evaluate((node) => {
    const cs = getComputedStyle(node)
    const name = cs.animationName
    const duration = cs.animationDuration
    // 进场动画可能已经播完（菜单只有 120ms）：清掉再挂回去，让它从头重播一遍，再停在第 0 帧读
    const el = node as HTMLElement
    el.style.animationName = 'none'
    void el.offsetWidth
    el.style.animationName = ''
    const anims = node.getAnimations()
    for (const a of anims) {
      a.pause()
      a.currentTime = 0
    }
    const from = getComputedStyle(node).transform
    for (const a of anims) a.finish()
    return { name, duration, from }
  })
}

interface Exit {
  /** 关掉之后的退场动画（data-state="closed" 时的 animationName / animationDuration）。 */
  name: string
  duration: string
  /** 退场动画的 animationend 之后，又过了几帧元素才离开 DOM。 */
  framesAfterEnd: number
  /** 从按键 / 按下指针到元素离开 DOM 的毫秒数。 */
  ms: number
}

/**
 * 关掉一个覆盖层，看它怎么离开：退场动画的名字和时长、animationend 之后几帧被拿掉、一共用了多久。
 * 「300ms 内离开」由两件事保证：退场时长不超过 140ms，animationend 之后一两帧内就拿掉（不等别的）。
 * 墙钟时间只作兜底：无头 Chrome 是软件渲染，带遮罩（backdrop-filter 模糊）的对话框一帧要 50–140ms，
 * 同样的代码在开发机上量到 285–870ms，随机器负载变，不拿它卡 300ms。
 */
async function exitOf(page: Page, el: Locator, close: () => Promise<void>): Promise<Exit> {
  const handle = await el.elementHandle()
  if (!handle) throw new Error('overlay element is gone before closing')
  await page.evaluate((node) => {
    const w = window as unknown as { __exit?: Promise<Exit> }
    let start = 0
    const mark = (): void => {
      if (start === 0) start = performance.now()
    }
    document.addEventListener('keydown', mark, { capture: true, once: true })
    document.addEventListener('pointerdown', mark, { capture: true, once: true })
    let ended = false
    node.addEventListener('animationend', (e) => {
      if (e.target === node && (node as HTMLElement).dataset.state === 'closed') ended = true
    })
    w.__exit = new Promise((resolve) => {
      let name = ''
      let duration = ''
      let framesAfterEnd = 0
      const tick = (): void => {
        if (node.isConnected) {
          if ((node as HTMLElement).dataset.state === 'closed' && !name) {
            const cs = getComputedStyle(node)
            name = cs.animationName
            duration = cs.animationDuration
          }
          if (ended) framesAfterEnd += 1
          requestAnimationFrame(tick)
          return
        }
        resolve({ name, duration, framesAfterEnd, ms: performance.now() - start })
      }
      tick()
    })
  }, handle)
  await close()
  return page.evaluate(() => (window as unknown as { __exit: Promise<Exit> }).__exit)
}

/** 退场：动画名和时长对，animationend 之后最多两帧就离开 DOM，总时间有兜底。 */
function expectExit(exit: Exit, name: string, duration: string): void {
  expect(exit.name).toBe(name)
  expect(exit.duration).toBe(duration)
  expect(exit.framesAfterEnd).toBeLessThanOrEqual(2)
  expect(exit.ms).toBeLessThan(1_500)
}

/** `matrix(a, b, c, d, tx, ty)` 的六个数。 */
function matrix(transform: string): number[] {
  const body = /^matrix\(([^)]+)\)$/.exec(transform)?.[1]
  if (body === undefined) throw new Error(`not a 2d matrix: ${transform}`)
  return body.split(',').map((v) => Number(v.trim()))
}

test.describe.serial('覆盖层的进出场动画', () => {
  let device: PairedBrowser
  let page: Page
  /** 节点首页（`/n/<id>`），配对后记下：去过别的页面后 `nodeBase(page)` 就取不到了。 */
  let home = ''

  test.beforeAll(async ({ browser }) => {
    test.skip(!readState().daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
    device = await pairNewBrowser(browser, readState(), { deviceName: 'e2e-motion' })
    page = device.page
    home = nodeBase(page)
  })

  test.afterAll(async () => {
    await device?.context.close()
  })

  async function openAccountMenu(): Promise<Locator> {
    await page.getByTestId('account-menu').first().click()
    return page.getByRole('menu')
  }

  async function openPalette(): Promise<Locator> {
    await expect(page.getByTestId('sidebar')).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await page.keyboard.press('Control+K')
    const dialog = page.getByRole('dialog')
    await expect(dialog.getByRole('combobox')).toBeFocused()
    return dialog
  }

  test('菜单：从触发器那一边移过来 4px、120ms 淡入；退场 80ms 只淡出，播完就拿掉', async () => {
    await page.goto(home)
    const menu = await openAccountMenu()
    const enter = await enterOf(menu)
    expect(enter.name).toBe('anycon-pop-in')
    expect(enter.duration).toBe('0.12s')
    const side = await menu.getAttribute('data-side')
    const [, , , , tx, ty] = matrix(enter.from)
    // 菜单在触发器下面就从上面 4px 下来，在上面就从下面上来；左右同理
    const expected = { bottom: [0, -4], top: [0, 4], right: [-4, 0], left: [4, 0] }[
      side ?? 'bottom'
    ]
    expect([tx, ty]).toEqual(expected)
    const exit = await exitOf(page, menu, () => page.keyboard.press('Escape'))
    expectExit(exit, 'anycon-fade-out', '0.08s')
  })

  test('下拉列表：同菜单的进场', async () => {
    await page.goto('/todos')
    const filters = page.getByTestId('todos-filters')
    await expect(filters).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await filters.getByRole('combobox').first().click()
    const list = page.getByRole('listbox')
    const enter = await enterOf(list)
    expect(enter.name).toBe('anycon-pop-in')
    expect(enter.duration).toBe('0.12s')
    expect(matrix(enter.from).slice(4)).not.toEqual([0, 0])
    // Radix Select 关的时候直接拿掉，没有退场（DESIGN.md「动效」）
    await page.keyboard.press('Escape')
    await expect(list).toHaveCount(0)
  })

  test('对话框（命令面板）：从 0.97 放大、160ms；退场 100ms 缩到 0.98 淡出，播完就拿掉；遮罩淡入淡出', async () => {
    await page.goto(home)
    const dialog = await openPalette()
    const enter = await enterOf(dialog)
    expect(enter.name).toBe('anycon-dialog-in')
    expect(enter.duration).toBe('0.16s')
    const [a, , , d] = matrix(enter.from)
    expect(a).toBeCloseTo(0.97, 5)
    expect(d).toBeCloseTo(0.97, 5)
    const overlay = page.locator('.anim-overlay')
    const overlayEnter = await enterOf(overlay)
    expect(overlayEnter.name).toBe('anycon-fade-in')
    expect(overlayEnter.from).toBe('none')
    const exit = await exitOf(page, dialog, () => page.keyboard.press('Escape'))
    expectExit(exit, 'anycon-dialog-out', '0.1s')
    await expect(overlay).toHaveCount(0)
  })

  test('快速开关：连按 Esc、关了马上又开，最后不留残影，焦点回到页面', async () => {
    await page.goto(home)
    await openPalette()
    await page.keyboard.press('Escape')
    await page.keyboard.press('Escape')
    await page.keyboard.press('Control+K')
    await page.keyboard.press('Escape')
    await openAccountMenu()
    await page.keyboard.press('Escape')
    await page.getByTestId('account-menu').first().click()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(page.getByRole('menu')).toHaveCount(0)
    await expect(
      page.locator(
        '.anim-overlay, [data-state="closed"].anim-pop, [data-state="closed"].anim-dialog',
      ),
    ).toHaveCount(0)
    // 菜单关掉后焦点回到它的触发器（退场动画期间焦点已经出来了，不等动画）
    await expect(page.getByTestId('account-menu').first()).toBeFocused()
  })

  test('关掉菜单后马上再点触发器：菜单重新打开（退场中的菜单不把这次点击当成点了外面）', async () => {
    await page.goto(home)
    const menu = await openAccountMenu()
    await expect(menu).toBeVisible()
    // 在退场动画（80ms）里按下：直接派发 pointerdown，不等 Playwright 的可点击检查
    await page.keyboard.press('Escape')
    await page.getByTestId('account-menu').first().dispatchEvent('pointerdown', {
      button: 0,
      pointerType: 'mouse',
      isPrimary: true,
    })
    await expect(page.getByRole('menu')).toBeVisible()
    await expect(page.getByRole('menu')).toHaveAttribute('data-state', 'open')
    await page.keyboard.press('Escape')
    await expect(page.getByRole('menu')).toHaveCount(0)
  })

  test('提示：从下面 8px 上来、160ms；点关闭后 100ms 淡出，播完就拿掉', async () => {
    await page.goto('/todos')
    await expect(page.getByTestId('todos-page')).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await page.getByTestId('sidebar-capture').click()
    await page.getByTestId('capture-input').fill('motion check')
    await page.getByTestId('capture-send').click()
    const toast = page.getByTestId('toaster').locator('li[data-toast-id]').last()
    const enter = await enterOf(toast)
    expect(enter.name).toBe('anycon-toast-in')
    expect(enter.duration).toBe('0.16s')
    expect(matrix(enter.from).slice(4)).toEqual([0, 8])
    const exit = await exitOf(page, toast, () => toast.locator('[data-toast-close]').click())
    expectExit(exit, 'anycon-fade-out', '0.1s')
  })

  test('手机：抽屉从左边整个宽度滑进、200ms；底部弹层从下面升起；退场 140ms，播完就拿掉', async () => {
    await page.setViewportSize({ width: 390, height: 844 })
    try {
      await page.goto(home)
      await page.getByTestId('menu-button').click()
      const drawer = page.getByRole('dialog')
      const enter = await enterOf(drawer)
      expect(enter.name).toBe('anycon-drawer-in')
      expect(enter.duration).toBe('0.2s')
      const width = await drawer.evaluate((el) => el.getBoundingClientRect().width)
      expect(matrix(enter.from)[4]).toBeCloseTo(-width, 0)
      const exit = await exitOf(page, drawer, () => page.keyboard.press('Escape'))
      expectExit(exit, 'anycon-drawer-out', '0.14s')

      await page.goto(`${home}/new`)
      await page.getByTestId('composer-options-button').click()
      const sheet = page.getByTestId('options-sheet')
      const sheetEnter = await enterOf(sheet)
      expect(sheetEnter.name).toBe('anycon-sheet-in')
      expect(sheetEnter.duration).toBe('0.2s')
      const height = await sheet.evaluate((el) => el.getBoundingClientRect().height)
      expect(matrix(sheetEnter.from)[5]).toBeCloseTo(height, 0)
      const sheetExit = await exitOf(page, sheet, () => page.keyboard.press('Escape'))
      expectExit(sheetExit, 'anycon-sheet-out', '0.14s')
    } finally {
      await page.setViewportSize({ width: 1280, height: 720 })
    }
  })

  test('减弱动效：只淡入淡出，第 0 帧没有位移和缩放', async () => {
    await page.emulateMedia({ reducedMotion: 'reduce' })
    try {
      await page.goto(home)
      const menu = await openAccountMenu()
      const menuEnter = await enterOf(menu)
      expect(menuEnter.name).toBe('anycon-fade-in')
      expect(menuEnter.from).toBe('none')
      await page.keyboard.press('Escape')
      await expect(menu).toHaveCount(0)

      const dialog = await openPalette()
      const dialogEnter = await enterOf(dialog)
      expect(dialogEnter.name).toBe('anycon-fade-in')
      expect(dialogEnter.from).toBe('none')
      const exit = await exitOf(page, dialog, () => page.keyboard.press('Escape'))
      expectExit(exit, 'anycon-fade-out', '0.1s')
    } finally {
      await page.emulateMedia({ reducedMotion: null })
    }
  })
})
