import { useRef, useState, type KeyboardEvent } from 'react'
import { Plus, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { addListEntry } from './limits'

/**
 * 字符串列表的编辑器（配置里 `kind = list` 的项）：每条一行、带删除按钮，下面一个输入框加新条目。
 * 条目去掉首尾空白，空的和重复的不加；到 `max` 条后不能再加。条目内容的格式（绝对路径、变量名……）由节点校验，这里不猜。
 * `labelId`：外面标出这一项名字的元素；`describedBy`：外面和这一项相关的说明 / 错误的元素 id（空格分隔），挂在输入框上。
 * 手机上：删除按钮和「添加」按钮都有 36px 以上的点击区域，输入框占满一行；回车就是添加，不会提交外面的表单。
 */
export function ListEditor({ id, label, labelId, describedBy, value, max, disabled, invalid, onChange }: { id: string; label: string; labelId?: string; describedBy?: string; value: string[]; max?: number | null; disabled?: boolean; invalid?: boolean; onChange: (v: string[]) => void }) {
  const { t } = useTranslation()
  const [text, setText] = useState('')
  // 输入法选词时的 Enter 属于输入法：不能当成「添加」，否则把没选完的拼音加进列表
  const composing = useRef(false)
  const full = max != null && value.length >= max
  const entry = text.trim()
  const duplicate = entry !== '' && value.includes(entry)

  const add = (): void => {
    if (entry === '' || duplicate || full) return
    onChange(addListEntry(value, entry))
    setText('')
  }
  const onKey = (e: KeyboardEvent<HTMLInputElement>): void => {
    if (e.key !== 'Enter' || composing.current || e.nativeEvent.isComposing) return
    e.preventDefault()
    add()
  }

  return (
    <div className="w-full space-y-2" role="group" aria-labelledby={labelId} data-testid={id}>
      {value.length === 0 ? (
        <p className="text-xs text-fg-subtle" data-testid={`${id}-empty`}>
          {t('nodeSettings.limits.listEmpty')}
        </p>
      ) : (
        <ul className="space-y-1" aria-label={label}>
          {value.map((v) => (
            <li key={v} className="flex items-center gap-2 rounded-md border border-border bg-surface px-2.5 py-1" data-testid={`${id}-entry`}>
              <span className="min-w-0 flex-1 break-all font-mono text-xs">{v}</span>
              <Button size="icon" variant="ghost" aria-label={t('nodeSettings.limits.listRemove', { entry: v })} disabled={disabled} onClick={() => onChange(value.filter((x) => x !== v))} data-testid={`${id}-remove`}>
                <X className="size-4" />
              </Button>
            </li>
          ))}
        </ul>
      )}
      <div className="flex items-center gap-2">
        <Input id={`${id}-input`} data-testid={`${id}-input`} aria-label={t('nodeSettings.limits.listAddLabel', { label })} className="min-w-0 flex-1 font-mono text-xs" value={text} disabled={disabled || full} aria-invalid={invalid || duplicate ? true : undefined} aria-describedby={describedBy} onCompositionStart={() => (composing.current = true)} onCompositionEnd={() => (composing.current = false)} placeholder={t('nodeSettings.limits.listPlaceholder')} onChange={(e) => setText(e.target.value)} onKeyDown={onKey} />
        <Button size="sm" variant="outline" icon={<Plus className="size-4" />} disabled={disabled || full || entry === '' || duplicate} onClick={add} data-testid={`${id}-add`}>
          {t('nodeSettings.limits.listAdd')}
        </Button>
      </div>
      {duplicate ? (
        <p className="text-xs text-danger" role="alert">
          {t('nodeSettings.limits.listDuplicate')}
        </p>
      ) : null}
      {full ? <p className="text-xs text-fg-subtle">{t('nodeSettings.limits.listFull', { max })}</p> : null}
    </div>
  )
}
