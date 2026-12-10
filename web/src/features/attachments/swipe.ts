// 手机上看大图时向下滑 = 关闭（spec/web.md § 4.6「附件」）。判定是纯函数：只认触摸（鼠标没有滑动，关闭有按钮和 Esc）、
// 主要是竖向、向下、够远或者够快。滑动不是唯一的关闭入口，右上角的关闭按钮一直在。

/** 向下滑多远一定算数（像素）。 */
export const DISMISS_DISTANCE = 96
/** 快速一甩：这么快（像素 / 毫秒）且至少这么远（像素）也算，像系统相册那样不用拖很远。 */
export const DISMISS_VELOCITY = 0.5
export const DISMISS_FLICK_MIN = 24
/** 纵向位移要比横向大这么多倍，斜着划不算。 */
export const DISMISS_RATIO = 1.2

/** 是不是一次「向下」的滑动（不管远近）。 */
function downward(dx: number, dy: number): boolean {
  return dy > 0 && dy >= Math.abs(dx) * DISMISS_RATIO
}

export function dismissVerdict(dx: number, dy: number, ms: number, pointerType: string): boolean {
  if (pointerType !== 'touch' || !downward(dx, dy)) return false
  if (dy >= DISMISS_DISTANCE) return true
  return dy >= DISMISS_FLICK_MIN && ms > 0 && dy / ms >= DISMISS_VELOCITY
}

/** 跟手时对话框往下移多少：只向下，不封顶（松手没到就弹回去）。 */
export function dismissOffset(dx: number, dy: number): number {
  return downward(dx, dy) ? dy : 0
}

/** 跟手时遮罩的不透明度：往下拖得越远越淡，最淡到 0.4，让人看出「再拖就关了」。 */
export function dismissOverlayOpacity(offset: number): number {
  return 1 - Math.min(offset / (DISMISS_DISTANCE * 4), 0.6)
}
