// 密度按指针类型分（web/DESIGN.md「字号」「响应式」）：细指针（鼠标）下界面文字 13px、控件 32 / 28px、顶栏 40px、行内图标 14px；
// 粗指针（触屏）下 14px / 36 / 32 / 48 / 16px。「文字大小 = 小」时界面文字不再叠加缩一档。
// 只看计算出来的尺寸：在登录页上挂一个探针元素读 getComputedStyle，不依赖哪个页面用了哪个类。
import { expect, test, type Page } from '@playwright/test'

interface Sizes {
  text: string
  control: string
  controlSm: string
  header: string
  icon: string
}

async function measure(page: Page): Promise<Sizes> {
  return page.evaluate(() => {
    const probe = (cls: string): CSSStyleDeclaration => {
      const el = document.createElement('div')
      el.className = cls
      document.body.appendChild(el)
      return getComputedStyle(el)
    }
    return {
      text: probe('text-sm').fontSize,
      control: probe('h-control').height,
      controlSm: probe('h-control-sm').height,
      header: probe('h-header').height,
      icon: probe('size-icon').width,
    }
  })
}

async function openLogin(page: Page): Promise<void> {
  await page.goto('/login')
  await expect(page.getByTestId('login-email-input')).toBeVisible()
}

test.describe('细指针（桌面）', () => {
  test('界面文字 13px，控件 32 / 28px，顶栏 40px，行内图标 14px', async ({ page }) => {
    await openLogin(page)
    expect(await page.evaluate(() => matchMedia('(pointer: fine)').matches)).toBe(true)
    expect(await measure(page)).toEqual({
      text: '13px',
      control: '32px',
      controlSm: '28px',
      header: '40px',
      icon: '14px',
    })
  })

  test('「文字大小 = 小」：界面文字是 12.25px，不再叠加缩一档；「大」是 14.625px', async ({
    page,
  }) => {
    await openLogin(page)
    await page.evaluate(() => (document.documentElement.dataset.font = 'sm'))
    expect((await measure(page)).text).toBe('12.25px')
    await page.evaluate(() => (document.documentElement.dataset.font = 'lg'))
    expect((await measure(page)).text).toBe('14.625px')
  })
})

test.describe('粗指针（触屏）', () => {
  test.use({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 844 } })

  test('界面文字 14px，控件 36 / 32px，顶栏 48px，行内图标 16px', async ({ page }) => {
    await openLogin(page)
    expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true)
    expect(await measure(page)).toEqual({
      text: '14px',
      control: '36px',
      controlSm: '32px',
      header: '48px',
      icon: '16px',
    })
  })
})
