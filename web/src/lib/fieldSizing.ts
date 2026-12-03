// 输入框按内容自动增高：浏览器支持 `field-sizing: content` 时交给 CSS，不支持时组件自己用脚本量高度。
// CSS 那一半写在组件的 class 里（`supports-[field-sizing:content]:…`），和这里的判断是同一个条件。

/** 浏览器支持 `field-sizing: content`。没有 `CSS.supports` 的环境（测试、很旧的浏览器）当作不支持。 */
export function supportsFieldSizing(): boolean {
  return typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('field-sizing', 'content')
}
