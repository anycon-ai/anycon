import { useRef, useState, type FormEvent } from 'react'
import { KeyRound } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { NodeSetEnrollPasswordParams } from '@/protocol'
import { describeError } from '@/lib/errors'
import { focusAfterFailure } from '@/lib/focus'
import { MIN_PASSWORD_CHARS, passwordLongEnough } from '@/lib/password'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'

/**
 * `/setup` 配对完成后：问要不要给这台节点设口令（ADR-36）。口令让用户出门在外、手边没有已配对设备时，
 * 在任何设备上解锁这台节点。可以跳过；之后在节点设置的「接入」标签里设。口令只在这个组件的状态里，提交后立刻清掉。
 */
export function PasswordStep({ nodeId, onDone }: { nodeId: string; onDone: () => void }) {
  const { t } = useTranslation()
  const ready = useNodes((s) => s.byId[nodeId]?.conn === 'ready')
  const [first, setFirst] = useState('')
  const [second, setSecond] = useState('')
  /** 上一次提交时没过的检查：提交时才算，改了任一个框就清掉（不在输入途中报错）。 */
  const [problem, setProblem] = useState<'short' | 'mismatch' | null>(null)
  const [busy, setBusy] = useState(false)
  const firstInput = useRef<HTMLInputElement>(null)
  const secondInput = useRef<HTMLInputElement>(null)

  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault()
    if (!ready) return
    // 没过的那个框拿到焦点，读屏连同下面的错误一起读
    if (!passwordLongEnough(first)) {
      setProblem('short')
      focusAfterFailure(firstInput.current)
      return
    }
    if (first !== second) {
      setProblem('mismatch')
      focusAfterFailure(secondInput.current)
      return
    }
    const password = first
    setFirst('')
    setSecond('')
    setBusy(true)
    try {
      const params: NodeSetEnrollPasswordParams = { password }
      await rpc().request(nodeId, 'node.set_enroll_password', params)
      toast.success(t('enrollTab.passwordSaved'))
      onDone()
    } catch (err) {
      toast.error(describeError(err, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="space-y-4 text-left" onSubmit={(e) => void submit(e)} noValidate data-testid="setup-password">
      <div className="flex items-center gap-2">
        <KeyRound className="size-5 text-accent-text" aria-hidden />
        <h1 className="text-lg font-semibold">{t('setup.passwordTitle')}</h1>
      </div>
      <p className="text-sm text-fg-muted">{t('setup.passwordBody')}</p>
      {!ready ? <p className="text-xs text-fg-subtle">{t('setup.passwordConnecting')}</p> : null}
      <Field label={t('enrollTab.newPassword')} htmlFor="setup-pw-1" hint={t('enrollTab.passwordRule', { count: MIN_PASSWORD_CHARS })} error={problem === 'short' ? t('enrollTab.tooShort', { count: MIN_PASSWORD_CHARS }) : undefined} announce>
        <Input
          ref={firstInput}
          id="setup-pw-1"
          data-testid="setup-pw-1"
          type="password"
          autoComplete="new-password"
          required
          aria-invalid={problem === 'short' ? true : undefined}
          value={first}
          onChange={(e) => {
            setFirst(e.target.value)
            setProblem(null)
          }}
        />
      </Field>
      <Field label={t('enrollTab.repeatPassword')} htmlFor="setup-pw-2" error={problem === 'mismatch' ? t('enrollTab.mismatch') : undefined} announce>
        <Input
          ref={secondInput}
          id="setup-pw-2"
          data-testid="setup-pw-2"
          type="password"
          autoComplete="new-password"
          required
          aria-invalid={problem === 'mismatch' ? true : undefined}
          value={second}
          onChange={(e) => {
            setSecond(e.target.value)
            setProblem(null)
          }}
        />
      </Field>
      <div className="flex justify-between gap-2">
        <Button variant="ghost" onClick={onDone} disabled={busy} data-testid="setup-pw-skip">
          {t('setup.skip')}
        </Button>
        <Button type="submit" variant="primary" loading={busy} disabled={!ready} data-testid="setup-pw-submit">
          {t('enrollTab.savePassword')}
        </Button>
      </div>
    </form>
  )
}
