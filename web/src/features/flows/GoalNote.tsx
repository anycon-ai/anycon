// 运行开始之后清单项的标题或正文改过：说一声，并让人看到运行用的那一份（spec/web.md § 17.2）。运行卡片、gate、验收页和「待处理」的待验收详情共用。
// 比的是节点存着的那一项，不叠待发改动：没发到节点或被节点拒绝的改动，新的运行也用不到。
import { useTranslation } from 'react-i18next'
import type { FlowGoal, Todo } from '@/protocol'
import { Markdown } from '@/components/Markdown'
import { useNodeTodo } from '@/features/todos/store'
import { cleanOneLine } from '@/features/todos/validate'
import { ClampedBlock } from '@/ui/ClampedBlock'
import { Disclosure } from '@/ui/Disclosure'

type Text = Pick<Todo, 'title' | 'body'>

/** 按节点组装步骤消息的做法比：标题首尾、正文末尾的空白不进消息（daemon.md § 30.8），只差这些不算改过。 */
function sameText(a: Text, b: Text): boolean {
  return a.title.trim() === b.title.trim() && a.body.trimEnd() === b.body.trimEnd()
}

/**
 * `goal` 是 `flow.run_get` 给的开始时的文字；节点没给（旧版本、升级前开始的运行）、详情没读到、清单项不在缓存里或文字没变时
 * 什么都不画。`finished`：只留折叠的原文，不出提示句（结束了的运行卡片、验收的两处）。
 */
export function GoalNote({ goal, nodeId, todoId, finished = false }: { goal?: FlowGoal | null; nodeId: string; todoId: string; finished?: boolean }) {
  const { t } = useTranslation()
  const item = useNodeTodo(nodeId, todoId)
  if (!goal || !item || sameText(goal, item)) return null
  return (
    <div className="space-y-1 text-sm" data-testid="flow-goal-note">
      {finished ? null : <p className="text-warning">{t('flows.goal.edited')}</p>}
      <Disclosure title={t(finished ? 'flows.goal.finished' : 'flows.goal.show')} data-testid="flow-goal-toggle">
        <div className="space-y-2 rounded-md border border-border p-3" data-testid="flow-goal-text">
          <p className="font-semibold [overflow-wrap:anywhere]">{cleanOneLine(goal.title)}</p>
          {goal.body ? (
            <ClampedBlock>
              <Markdown text={goal.body} />
            </ClampedBlock>
          ) : (
            <p className="text-fg-subtle">{t('todos.noBody')}</p>
          )}
        </div>
      </Disclosure>
    </div>
  )
}
