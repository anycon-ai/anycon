// 行上的「归档」「查看」：复用会话页的动作（`archiveSession`），不另写一套。
// 有 worktree 的会话归档前要先问 worktree 怎么处理（和会话页的确认框同一个）。
import { useMemo, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { archiveSession } from '@/features/session/actions'
import { holdHandled, unmarkHandled } from '@/features/session/inflight'
import { ArchiveWorktreeDialog, effectiveChoice, type DisposeInfo } from '@/features/worktree/DisposeDialog'
import { describeArchiveError } from '@/features/worktree/errors'
import { setTodoState } from '@/features/todos/actions'
import { updateTodo } from '@/features/todos/service'
import { useEnroll } from '@/stores/enroll'
import { useGit } from '@/stores/git'
import type { SessionItem } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import type { InboxActions } from './InboxItems'

/** 目录已经没有了（removed）或根本没建成（failed）的 worktree 没什么可处理的：归档不弹框。 */
function disposeInfo(s: SessionItem): DisposeInfo | null {
  const wt = s.worktree
  if (!wt || wt.state === 'removed' || wt.state === 'failed') return null
  const git = useGit.getState().bySession[s.id]?.status
  return { branch: wt.branch, uncommitted: git?.uncommitted ?? 0, ahead: git?.ahead ?? 0, unpushed: git?.unpushed ?? 0 }
}

export function useInboxActions(): { actions: InboxActions; dialogs: ReactNode } {
  const { t } = useTranslation()
  const [archiving, setArchiving] = useState<{ session: SessionItem; info: DisposeInfo } | null>(null)
  const [busy, setBusy] = useState(false)

  const actions = useMemo<InboxActions>(
    () => ({
      archive: (s) => {
        const info = disposeInfo(s)
        if (info) {
          setArchiving({ session: s, info })
          return
        }
        holdHandled(`session:${s.id}`)
        archiveSession(s.node_id, s.id, true).catch((e: unknown) => {
          unmarkHandled(`session:${s.id}`)
          toast.error(describeArchiveError(e, t))
        })
      },
      acceptLater: (todo) => {
        holdHandled(`later:${todo.node_id}:${todo.id}`)
        void updateTodo(todo.node_id, todo.id, { reviewed: true })
      },
      dismissLater: (todo) => {
        void setTodoState(todo, 'dropped', { quiet: true, onProceed: () => holdHandled(`later:${todo.node_id}:${todo.id}`) })
      },
      // 批准 / 拒绝在对话框里做（点了才标「在这里处理的」，而且只有从这里打开的对话框才标，见 `EnrollRequestCard`）；只是打开又取消不算
      reviewEnroll: (e) => useEnroll.getState().openDialog(e.nodeId, e.info.enroll_id, { fromInbox: true }),
    }),
    [t],
  )

  const dialogs = archiving ? (
    <ArchiveWorktreeDialog
      open
      onOpenChange={(open) => {
        if (!open) setArchiving(null)
      }}
      info={archiving.info}
      busy={busy}
      onConfirm={(choice) => {
        const { session, info } = archiving
        setBusy(true)
        holdHandled(`session:${session.id}`)
        archiveSession(session.node_id, session.id, true, { worktree: effectiveChoice(choice, info).worktree })
          .then(() => setArchiving(null))
          .catch((e: unknown) => {
            unmarkHandled(`session:${session.id}`)
            toast.error(describeArchiveError(e, t))
          })
          .finally(() => setBusy(false))
      }}
    />
  ) : null

  return { actions, dialogs }
}
