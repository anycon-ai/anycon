// 在事件处理里（不是渲染时）查「减弱动效」：滚动用哪种行为。组件里要随偏好重渲染时用 `useReducedMotion`（features/onboarding/usePairView）。

/** 系统要求减弱动效。不支持 matchMedia 的环境（测试、旧浏览器）当作没有要求。 */
export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches
}

/** `scrollIntoView` / `scrollTo` 用的行为：减弱动效时直接跳过去，长距离的平滑滚动会让人不适。 */
export function scrollBehavior(): ScrollBehavior {
  return prefersReducedMotion() ? 'auto' : 'smooth'
}
