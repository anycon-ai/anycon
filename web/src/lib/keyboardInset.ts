// 软键盘弹起时让整页贴住看得见的区域（spec/web.md § 3「手机」）。
// iOS Safari 不认 viewport 的 `interactive-widget=resizes-content`：键盘弹起时布局视口和 `100dvh` 都不变，
// 键盘只是盖住页面底部，Safari 再平移可视区域把输入框露出来，输入区和键盘之间会空出一大段。
// 这里用 `visualViewport` 量出键盘盖住的高度：盖住了就在 <html> 上写 `data-keyboard`，并把可视区域的高度和
// 它在布局视口里的偏移写进 `--vv-height` / `--vv-top`，index.css 让外壳按它们固定在可视区域里。
// Android Chrome 靠 `interactive-widget` 已经缩了布局视口，量出来是 0，不受影响；桌面没有软键盘，也是 0。

/** 小于这个高度不算键盘：iOS 地址栏伸缩也会让两个高度差几十像素。 */
const MIN_KEYBOARD_PX = 120

/** 可视区域被键盘盖掉的高度（px），没有键盘或双指放大着时是 0。 */
export function keyboardInset(vv: VisualViewport, layoutHeight: number): number {
  // 放大时可视区域本来就比布局视口小，不是键盘
  if (vv.scale > 1.01) return 0
  const inset = layoutHeight - vv.height
  return inset >= MIN_KEYBOARD_PX ? Math.round(inset) : 0
}

/** 开始跟踪键盘。返回停止跟踪的函数（还原 <html> 上写的东西）。没有 `visualViewport` 的浏览器什么都不做。 */
export function installKeyboardInset(win: Window = window): () => void {
  const vv = win.visualViewport
  if (!vv) return () => {}
  const root = win.document.documentElement
  let frame = 0

  const clear = (): void => {
    delete root.dataset.keyboard
    root.style.removeProperty('--vv-height')
    root.style.removeProperty('--vv-top')
  }
  const update = (): void => {
    frame = 0
    // 布局视口的高度：clientHeight 不随键盘变（iOS），Android 用 resizes-content 时随键盘一起缩
    if (keyboardInset(vv, root.clientHeight) === 0) {
      clear()
      return
    }
    root.dataset.keyboard = 'open'
    root.style.setProperty('--vv-height', `${vv.height}px`)
    root.style.setProperty('--vv-top', `${vv.offsetTop}px`)
  }
  const schedule = (): void => {
    if (frame === 0) frame = win.requestAnimationFrame(update)
  }

  vv.addEventListener('resize', schedule)
  vv.addEventListener('scroll', schedule)
  update()
  return () => {
    vv.removeEventListener('resize', schedule)
    vv.removeEventListener('scroll', schedule)
    if (frame !== 0) win.cancelAnimationFrame(frame)
    clear()
  }
}
