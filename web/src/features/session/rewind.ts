// 回退区间使用原始事件序号，重叠时只显示覆盖整个区间的最新标记。
import type { Block, RewindBlock } from './reducer'

export function rewoundRanges(blocks: readonly Block[]): RewindBlock[] {
  const ranges: RewindBlock[] = []
  for (const block of blocks) {
    if (block.type !== 'rewind' || (block.scope !== 'conversation' && block.scope !== 'both')) continue
    while (ranges.length > 0 && ranges[ranges.length - 1]!.seq > block.toSeq) ranges.pop()
    ranges.push(block)
  }
  return ranges
}
