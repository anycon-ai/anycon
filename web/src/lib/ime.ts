// 输入法（IME）组合输入中的按键：日文、中文、韩文输入法用 Enter 确认候选、用 Esc 取消组合、用 ↑ ↓ 选词，
// 这些键属于输入法，自己处理按键的输入框（Enter 发送、Esc 关闭 / 停止、↑ ↓ 移动选中项）要先放过它们。

/** `isImeKey` 需要的两个字段；DOM 的 `KeyboardEvent` 本身就满足。 */
type KeyFields = Pick<KeyboardEvent, 'isComposing' | 'keyCode'>

/**
 * 这次按键是不是输入法在组合输入中处理的。
 *
 * 只看 `isComposing` 不够：Safari 把确认候选的 Enter 的 `keydown` 排在 `compositionend` 之后交给脚本，那时 `isComposing`
 * 已经是 false；但输入法处理的按键 `keyCode` 都是 229（`VK_PROCESSKEY`），两个一起看才可靠。
 * 先判断 `e.key` 再调用它：安卓的软键盘平时输入字符也报 229，只有落在 Enter / Esc / 方向键这些具体的键上时 229 才意味着组合输入。
 *
 * 接受 DOM 的 `KeyboardEvent`，也接受 React 的合成事件（取它的 `nativeEvent`）。
 */
export function isImeKey(e: KeyFields | { nativeEvent: KeyFields }): boolean {
  const n = 'nativeEvent' in e ? e.nativeEvent : e
  return n.isComposing || n.keyCode === 229
}
