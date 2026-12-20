import { useContext, useId, useRef, useState, type ReactNode } from 'react'
import { Trans, useTranslation } from 'react-i18next'
import type { Flow, FlowIssue, FlowOption, FlowResolve } from '@/protocol'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { command, useChecks } from '../Checks'
import { candidates } from '../model/candidates'
import { issueTarget, issueText, knownIssue } from '../model/issues'
import { refLabel, sentence } from '../model/sentence'
import { identifier, rows, type Construct, type Row, type Step } from '../model/outline'
import { Control, Count, grid, group, Identifier, Issues, moreTrigger, Problems, useProblems, wide, type Problem } from './Fields'
import { Outputs, Values } from './Outputs'
import { Conditions, RefPicker } from './Conditions'
import { roleName } from './summary'
import { Select, SelectOption } from '@/ui/Select'
import { Disclosure } from '@/ui/Disclosure'

function Options({ options, change }: { options: FlowOption[]; change: (options: FlowOption[]) => void }) {
  const { t } = useTranslation()
  const fresh = useRef(new Set<string>())
  return <div className={cn(wide, 'space-y-2')}>
    {options.map((option, i) => {
      const prefix = 'options[' + i + ']'
      return <div key={i} className={group}>
        <Control label={t('flows.option') + ' ' + (i + 1)} path={prefix + '.label'} value={option.label}
          onChange={label => change(options.with(i, { ...option, label: label || undefined }))}
          onBlur={() => {
            if (option.label && fresh.current.delete(option.value)) {
              change(options.with(i, { ...option, value: identifier(option.label, 'option', options.filter(o => o !== option).map(o => o.value)) }))
            }
          }} />
        <Identifier label={t('flows.value')} value={option.value} path={prefix + '.value'} taken={options.map(o => o.value)} change={value => change(options.with(i, { ...option, value }))} />
        <Button size="sm" onClick={() => change(options.filter((_, j) => j !== i))}>{t('flows.remove')}</Button>
      </div>
    })}
    <Button size="sm" disabled={options.length >= 8} onClick={() => {
      const value = identifier('', 'option', options.map(o => o.value))
      fresh.current.add(value)
      change([...options, { value }])
    }}>{t('flows.addOption')}</Button>
    <Problems path="options" />
  </div>
}

/** 不常用的字段收在这里。里面有问题时一打开就是展开的。收起时字段只隐藏不卸载：标识符的草稿要到提交时才写回流程。 */
function More({ children, problems }: { children: ReactNode; problems: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(problems)
  return <Disclosure open={open} onOpenChange={setOpen} keepMounted className={wide} triggerClassName={moreTrigger} title={t('flows.more')} contentClassName="mt-2 space-y-3">{children}</Disclosure>
}

/** 有没有落在主要字段以外的问题（决定「更多」是不是一打开就展开）。 */
function elsewhere(issues: FlowIssue[], primary: string[]) {
  return issues.some(i => {
    const path = issueTarget(i).path
    return knownIssue(i) && !!path && !primary.some(p => path === p || path.startsWith(p + '.') || path.startsWith(p + '['))
  })
}

/** 一步里不属于任何字段的问题（比如整步的大小）和这个版本不认识的问题，放在表单最后。 */
function StepWide() {
  const { t } = useTranslation()
  const unknown = useContext(Issues).filter(i => !knownIssue(i))
  return <>
    <Problems path="" />
    {unknown.map((i, j) => <p key={j} className="text-xs text-danger">{issueText(t, i)}</p>)}
  </>
}

function RoleSelect({ flow, value, path, change }: { flow: Flow; value: string; path: string; change: (role: string) => void }) {
  const { t } = useTranslation()
  return <Control label={t('flows.role')} path={path} value={value} onChange={change}>
    {!Object.hasOwn(flow.roles, value) && <SelectOption disabled value={value}>{value || '—'}</SelectOption>}
    {Object.keys(flow.roles).map(id => <SelectOption key={id} value={id}>{roleName(t, flow, id)}</SelectOption>)}
  </Control>
}

/** 做事和等人的步骤展开后的表单：先是最常用的字段，其余在「更多」里。字段和校验同 web.md § 17.5。 */
export function StepForm({ flow, row, node, online, issues, change, rename, generate }: {
  flow: Flow; row: Row; node: string; online: boolean; issues: Problem[]
  change: (step: Step) => void; rename: (id: string) => void; generate: () => void
}) {
  const { t } = useTranslation()
  const list = useId()
  const { step: s, order } = row
  const { checks, failed, retry } = useChecks(node, online && s.kind === 'check')
  const inputs = s.kind === 'agent' || s.kind === 'judge' ? s.inputs ?? [] : []
  const all = rows(flow.body)
  const title = <Control label={t('flows.stepTitle')} path="title" value={s.title} onChange={v => change({ ...s, title: v || undefined })} onBlur={generate} />
  const id = <Identifier value={s.id} taken={all.map(r => r.step.id)} change={rename} />
  const primary = ['title', ...{ agent: ['role', 'prompt'], check: ['name'], judge: ['question', 'values'], gate: ['form', 'of', 'note', 'options'] }[s.kind as 'agent'] ?? []]
  const upstream = (s.kind === 'agent' || s.kind === 'judge') && <>
    {inputs.map((input, i) => <div key={i} className={group}>
      <RefPicker flow={flow} path={'inputs[' + i + '].ref'} label={t('flows.input')} value={input.ref} options={candidates(flow, order, 'inputs')}
        change={({ ref }) => change({ ...s, inputs: inputs.with(i, { ...input, ref }) })} />
      <Control path={'inputs[' + i + '].label'} label={t('flows.label')} value={input.label} onChange={v => change({ ...s, inputs: inputs.with(i, { ...input, label: v || undefined }) })} />
      <Button size="sm" onClick={() => change({ ...s, inputs: inputs.filter((_, j) => j !== i) })}>{t('flows.remove')}</Button>
    </div>)}
    <Button size="sm" disabled={inputs.length >= 8} onClick={() => change({ ...s, inputs: [...inputs, { ref: { step: '', field: '' } }] })}>{t('flows.addInput')}</Button>
    <Problems path="inputs" />
    <Count path="retries" label={t('flows.retries')} min={0} max={3} value={s.retries ?? 0} change={retries => change({ ...s, retries })} />
  </>
  return <Issues value={issues}>
    <div className={cn(grid, 'text-sm [overflow-wrap:anywhere]')}>
      {s.kind === 'agent' && <>
        {title}
        <RoleSelect flow={flow} path="role" value={s.role} change={role => change({ ...s, role })} />
        <div className={wide}><Control label={t('flows.prompt')} path="prompt" bytes={8192} value={s.prompt} onChange={prompt => change({ ...s, prompt })} /></div>
        <More problems={elsewhere(issues, primary)}>
          {upstream}
          <Outputs outputs={s.outputs} change={outputs => change({ ...s, outputs })} />
          <label className="flex min-h-control items-center gap-2"><input type="checkbox" checked={s.changes === 'discard'} onChange={e => change({ ...s, changes: e.target.checked ? 'discard' : 'keep' })} />{t('flows.discard')}</label>
          {id}
        </More>
      </>}
      {s.kind === 'judge' && <>
        <div className={wide}>{title}</div>
        <div className={wide}><Control path="question" label={t('flows.question')} value={s.question} bytes={2048} onChange={question => change({ ...s, question })} hint={t('flows.judgeHint')} /></div>
        <div className={wide}><Values values={s.values} change={values => change({ ...s, values })} /><Problems path="values" /></div>
        <More problems={elsewhere(issues, primary)}>{upstream}{id}</More>
      </>}
      {s.kind === 'gate' && <>
        {title}
        <Control path="form" label={t('flows.form')} value={s.form} onChange={form => {
          if (form === 'review' || form === 'confirm' || form === 'question') change({ ...s, form, of: undefined, options: undefined })
        }}>
          {['confirm', 'review', 'question'].map(form => <SelectOption key={form} value={form}>{t(`flows.gate.${form}`)}</SelectOption>)}
        </Control>
        {s.form !== 'review' && <div className={wide}><Problems path="of" /></div>}
        {s.form !== 'question' && <div className={wide}><Problems path="options" /></div>}
        {s.form === 'review' && <div className={wide}><RefPicker flow={flow} path="of" label={t('flows.list')} value={s.of} options={candidates(flow, order, 'of')} change={({ ref }) => change({ ...s, of: ref })} /></div>}
        <div className={wide}><Control label={t(s.form === 'question' ? 'flows.question' : 'flows.note')} path="note" bytes={1024} value={s.note} onChange={v => change({ ...s, note: v || undefined })} /></div>
        {s.form === 'question' && <Options options={s.options ?? []} change={options => change({ ...s, options })} />}
        <More problems={elsewhere(issues, primary)}>{id}</More>
      </>}
      {s.kind === 'check' && <>
        {title}
        <div className="min-w-0 space-y-2">
          <Control path="name" label={t('flows.checkName')} value={s.name} list={list} onChange={name => change({ ...s, name })}
            error={s.name && !/^[a-z0-9_-]{1,32}$/.test(s.name) ? t('flows.checkFormat') : undefined} />
          <datalist id={list}>{[...Map.groupBy(checks ?? [], c => c.name)].map(([name, defs]) =>
            <option key={name} value={name}>{defs.map(c => c.project).join(', ')} · {command(defs[0]!)}</option>)}</datalist>
          {failed && <Button size="sm" onClick={retry}>{t('todos.retry')}</Button>}
        </div>
        <p className={cn(wide, 'text-xs text-fg-muted')}>{t('flows.checkHint')}</p>
        <More problems={elsewhere(issues, primary)}>{id}</More>
      </>}
      <div className={wide}><StepWide /></div>
    </div>
  </Issues>
}

/** 块的标题栏点开之后、紧挨在它下面的表单：标题，以及标题栏那句话放不下的设置。 */
export function BlockForm({ flow, row, issues, change, rename, generate, review, parallel }: {
  flow: Flow; row: Row & { step: Construct }; issues: Problem[]; parallel: boolean
  change: (step: Step) => void; rename: (id: string) => void; generate: () => void; review: () => void
}) {
  const { t } = useTranslation()
  const { step: s, order } = row
  const all = rows(flow.body)
  const concurrent = s.kind === 'parallel' || (s.kind === 'map' && parallel && (s.parallel ?? 1) > 1)
  return <Issues value={issues}>
    <div className={cn(grid, 'text-sm [overflow-wrap:anywhere]')}>
      <div className={wide}><Control label={t('flows.stepTitle')} path="title" value={s.title} onChange={v => change({ ...s, title: v || undefined })} onBlur={generate} /></div>
      {s.kind === 'loop' && <div className={wide}><Conditions flow={flow} order={order} path="until" value={s.until} change={until => change({ ...s, until })} /></div>}
      {s.kind === 'map' && issues.some(i => i.code === 'ungated_map') && <div className={cn(wide, 'space-y-1 text-warning')}>{t('flows.issue.ungated_map')}
        <Button size="sm" disabled={all.length >= 64} onClick={review}>{t('flows.addReview')}</Button></div>}
      {s.kind === 'map' && (s.parallel ?? 1) <= 1 && <div className={wide}><Problems path="resolve" /></div>}
      {s.kind === 'map' && parallel && <>
        <Count path="parallel" label={t('flows.parallelCount')} max={8} value={s.parallel ?? 1} change={parallel => change({ ...s, parallel })}
          onBlur={() => {
            if (s.parallel !== 1) return
            const serial = { ...s }
            delete serial.parallel
            delete serial.resolve
            change(serial)
          }} />
        <p className={cn(wide, 'text-xs text-fg-muted')}>{t('flows.parallelHint')}</p>
      </>}
      {s.kind === 'parallel' && <>
        <p className={cn(wide, 'text-xs text-fg-muted')}>{t('flows.parallelHint')}</p>
        <div className={wide}><Problems path="branches" /></div>
      </>}
      {concurrent && <div className={wide}><Resolve flow={flow} value={s.resolve} change={resolve => change({ ...s, resolve })} /></div>}
      {s.kind === 'choice' && <div className={wide}><Problems path="branches" /></div>}
      <div className={wide}><Problems path="body" /></div>
      <More problems={issues.some(i => issueTarget(i).path === 'id')}><Identifier value={s.id} taken={all.map(r => r.step.id)} change={rename} /></More>
      <div className={wide}><StepWide /></div>
    </div>
  </Issues>
}

/** 标题栏那句话里的小控件：比表单里的矮一档，粗指针上照样 44px。 */
/** 那句话按普通文字排，控件是行内的块，标点贴着控件；窄屏上整句折行。 */
const sentenceClass = 'min-w-0 px-1 text-[0.8125rem] leading-9 [&>*]:align-middle pointer-coarse:leading-[3rem]'
const inline = 'inline-block h-control-sm rounded-md border border-border-strong bg-surface text-[0.8125rem] font-medium text-fg focus-visible:-outline-offset-2 disabled:opacity-60 aria-invalid:border-danger pointer-coarse:h-11 pointer-coarse:text-[max(1rem,16px)]'

function InlineCount({ label, path, value, max, change }: { label: string; path: string; value: number; max: number; change: (value: number) => void }) {
  const problem = useProblems(path)
  const valid = Number.isInteger(value) && 1 <= value && value <= max
  // 数字按整个框居中，不继承外层句子的行高，也不给右侧的原生步进按钮分走文字宽度。
  return <input type="number" aria-label={label} min={1} max={max} value={value} aria-invalid={!valid || !!problem.error}
    className={cn(inline, 'w-14 px-4 text-center leading-normal tabular-nums [&::-webkit-inner-spin-button]:-me-3')}
    onChange={e => change(Number(e.target.value))} />
}

/**
 * 循环和逐项的标题栏里那句话，参数就地改：「最多 [3] 轮，直到 <条件>」「对 [列表] 的每一条，最多 [10] 条」。
 * 条件编辑器放不进一行，那一段是一个按钮，点开的表单就在标题栏下面。
 */
export function BlockHead({ flow, row, issues, change, open, toggle, controls }: {
  flow: Flow; row: Row & { step: Construct }; issues: Problem[]; change: (step: Step) => void
  open: boolean; toggle: () => void; controls?: string
}) {
  const { t } = useTranslation()
  const { step: s, order } = row
  if (s.kind === 'loop') return <Issues value={issues}>
    <span className={sentenceClass}>
      <Trans i18nKey="flows.loopHead" components={{
        max: <InlineCount label={t('flows.rounds')} path="max" value={s.max} max={20} change={max => change({ ...s, max })} />,
        until: <button type="button" aria-expanded={open} aria-controls={controls} onClick={toggle}
          className="inline-flex min-h-8 items-center rounded-md border border-border-strong bg-surface px-2 py-1 text-left leading-tight font-medium hover:bg-bg-hover pointer-coarse:min-h-11">{sentence(t, flow, s.until)}</button>,
      }} />
    </span>
  </Issues>
  if (s.kind === 'map') {
    const options = candidates(flow, order, 'over')
    const key = (ref: { step: string; field: string }) => JSON.stringify([ref.step, ref.field])
    const current = options.find(c => c.ref.step === s.over.step && c.ref.field === s.over.field)
    return <Issues value={issues}>
      <span className={sentenceClass}>
        <Trans i18nKey="flows.mapHead" components={{
          list: <ListSelect label={t('flows.list')} value={current ? key(current.ref) : ''}
            onChange={value => {
              const candidate = options.find(c => key(c.ref) === value)
              if (candidate) change({ ...s, over: candidate.ref, max: candidate.output.type === 'list' ? candidate.output.max_items : s.max })
            }}>
            <SelectOption value="" disabled>{s.over.step ? s.over.step + '.' + s.over.field : t('flows.unset')}</SelectOption>
            {options.map(c => <SelectOption key={key(c.ref)} value={key(c.ref)}>{refLabel(t, flow, c.ref)}{c.previous ? ' · ' + t('flows.previous') : ''}</SelectOption>)}
          </ListSelect>,
          max: <InlineCount label={t('flows.maxItems')} path="max" value={s.max} max={50} change={max => change({ ...s, max })} />,
        }} />
        {(s.parallel ?? 1) > 1 && t('flows.parallelEach', { n: s.parallel })}
      </span>
    </Issues>
  }
  if (s.kind === 'parallel') return <span className="text-[0.8125rem] text-fg-muted">{t('flows.parallelSummary', { n: s.branches.length })}</span>
  return null
}

function ListSelect({ label, value, onChange, children }: { label: string; value: string; onChange: (value: string) => void; children: ReactNode }) {
  const problem = useProblems('over')
  return <Select aria-label={label} value={value} aria-invalid={!!problem.error} className={cn(inline, 'inline-flex w-auto max-w-56 gap-1 px-2 align-middle')} onValueChange={onChange}>{children}</Select>
}

function Resolve({ flow, value, change }: { flow: Flow; value?: FlowResolve | null; change: (value?: FlowResolve) => void }) {
  const { t } = useTranslation()
  return <div className={group}>
    <Control path="resolve" label={t('flows.resolveWhen')} value={value ? 'agent' : 'pause'} onChange={v => change(v === 'agent' ? { role: Object.keys(flow.roles)[0] ?? '' } : undefined)}>
      <SelectOption value="pause">{t('flows.resolvePause')}</SelectOption>
      <SelectOption value="agent">{t('flows.resolveAgent')}</SelectOption>
    </Control>
    {value && <>
      <RoleSelect flow={flow} path="resolve.role" value={value.role} change={role => change({ ...value, role })} />
      <Control path="resolve.prompt" label={t('flows.resolvePrompt')} bytes={8192} value={value.prompt} onChange={prompt => change({ ...value, prompt: prompt || undefined })} />
      <Count path="resolve.retries" label={t('flows.resolveRetries')} min={0} max={3} value={value.retries ?? 0} change={retries => change({ ...value, retries })} />
    </>}
  </div>
}
