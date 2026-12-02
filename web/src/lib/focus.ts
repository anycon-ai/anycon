// 提交失败之后把焦点放回要改的输入框。

/**
 * 提交失败（本地检查没过，或者服务器 / 节点回了错）后把焦点放到 `el` 上，让用户直接重输。
 * 请求期间提交按钮是禁用的，点了按钮的人焦点已经掉到 `<body>` 上：再敲的字没有去处，手机键盘也收起来了。
 * 只在焦点还在这个表单里、或者已经丢了的时候才移；等待期间用户去了别处就不抢。焦点已经在 `el` 上时什么都不做。
 */
export function focusAfterFailure(el: HTMLElement | null): void {
  if (!el?.isConnected) return
  const active = el.ownerDocument.activeElement
  if (active === el) return
  const form = el.closest('form')
  if (active === null || active === el.ownerDocument.body || (form !== null && form.contains(active))) el.focus()
}
