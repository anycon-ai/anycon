// 工具类别的图标（web/DESIGN.md「工具行」）：对话里的工具行、等审批的卡片和它批准后的那一行共用一张表，同一类调用处处是同一个图标。
import { Bot, FilePen, FileText, Globe, ListTree, Puzzle, Search, SquareTerminal, type LucideIcon } from 'lucide-react'
import type { ToolCategory } from '@/protocol'

export const CATEGORY_ICON: Record<ToolCategory, LucideIcon> = {
  shell: SquareTerminal,
  file_edit: FilePen,
  file_read: FileText,
  search: Search,
  web: Globe,
  subagent: Bot,
  mcp: Puzzle,
  other: Puzzle,
}

/** 思考行。 */
export { AnyconMark as THINKING_ICON } from '@/components/Logo'
/** 收起的一组步骤的摘要行。 */
export const STEPS_ICON: LucideIcon = ListTree
