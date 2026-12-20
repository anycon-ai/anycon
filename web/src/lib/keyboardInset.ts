// 软键盘弹起时让整页贴住看得见的区域（spec/web.md § 3「手机」）。
// 键盘可能只盖住布局视口底部，也可能让两个视口同时变矮。iOS 还可能滚动文档来露出光标。
// 把可视区域的高度和文档坐标交给 index.css，输入区从可视区域底边向上展开。
import { isIos } from './device'

/** 小于这个高度不算键盘：iOS 地址栏伸缩也会让两个高度差几十像素。 */
const MIN_KEYBOARD_PX = 120

/** 可视区域比键盘收起时少了多少（px），没有键盘或双指放大着时是 0。 */
export function keyboardInset(vv: VisualViewport, fullHeight: number): number {
  // 放大时可视区域本来就比布局视口小，不是键盘
  if (vv.scale > 1.01) return 0
  const inset = fullHeight - vv.height
  return inset >= MIN_KEYBOARD_PX ? Math.round(inset) : 0
}

/** 开始跟踪键盘。返回停止跟踪的函数（还原 <html> 上写的东西）。没有 `visualViewport` 的浏览器什么都不做。 */
export function installKeyboardInset(win: Window = window): () => void {
  const vv = win.visualViewport
  if (!vv) return () => {}
  const root = win.document.documentElement
  const ios = isIos()
  let width = root.clientWidth
  let fullHeight = root.clientHeight
  let frame = 0

  const clear = (): void => {
    delete root.dataset.keyboard
    root.style.removeProperty('--vv-height')
    root.style.removeProperty('--vv-top')
  }
  const update = (): void => {
    frame = 0
    // iOS 的 clientHeight 和 visualViewport.height 可能一起缩小。编辑期间保留同一屏宽下
    // 键盘弹起前的高度。横竖屏切换后重新量，Android 继续交给 interactive-widget。
    const editing = ios && win.document.activeElement?.matches('textarea, input, [contenteditable="true"]')
    const height = root.clientHeight
    fullHeight = editing && width === root.clientWidth ? Math.max(fullHeight, height) : height
    width = root.clientWidth
    if (keyboardInset(vv, fullHeight) === 0) {
      clear()
      return
    }
    root.dataset.keyboard = 'open'
    root.style.setProperty('--vv-height', `${vv.height}px`)
    // 绝对定位用文档坐标。Safari 为露出光标滚动时，scrollY 可能先于 pageTop 更新。
    // 两者都包含文档滚动，不能相加。可视区域顶边不会在布局视口顶边之上。
    root.style.setProperty('--vv-top', `${Math.max(vv.pageTop, win.scrollY)}px`)
  }
  const schedule = (): void => {
    if (frame === 0) frame = win.requestAnimationFrame(update)
  }

  vv.addEventListener('resize', schedule)
  vv.addEventListener('scroll', schedule)
  // 布局视口本身滚动时 offsetTop 可以不变，只有 window 收到 scroll。
  win.addEventListener('scroll', schedule)
  win.addEventListener('resize', schedule)
  win.addEventListener('focusin', schedule)
  win.addEventListener('focusout', schedule)
  update()
  return () => {
    vv.removeEventListener('resize', schedule)
    vv.removeEventListener('scroll', schedule)
    win.removeEventListener('scroll', schedule)
    win.removeEventListener('resize', schedule)
    win.removeEventListener('focusin', schedule)
    win.removeEventListener('focusout', schedule)
    if (frame !== 0) win.cancelAnimationFrame(frame)
    clear()
  }
}
