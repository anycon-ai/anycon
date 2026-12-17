// 输入框工具栏的两头（web/DESIGN.md「输入框」）：「＋」和上下文放在左组最前面，停止 / 发送放在右组最后。
// 选项栏（SettingsControls 的内联布局）在输入框里渲染时从这里取，折行时它们跟着各自那一组走。
import { createContext, type ReactNode } from 'react'

export interface ComposerSlots {
  start: ReactNode
  end: ReactNode
}

export const ComposerSlotsContext = createContext<ComposerSlots | null>(null)
