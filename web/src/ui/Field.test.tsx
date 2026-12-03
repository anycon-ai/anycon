// 输入控件：宽度和字号缺省值让位给调用方给的（`cn` 不合并冲突的类）、触屏上的最小字号、焦点描边，
// 以及 Field 把说明 / 错误连到控件的 `aria-describedby` 上。
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { Field, Input, Select, Textarea } from './Field'

const classes = (id: string): string[] => screen.getByTestId(id).className.split(/\s+/)

describe('field width', () => {
  it('fills the row when the caller gives no width', () => {
    render(
      <>
        <Input data-testid="i" />
        <Select data-testid="s" className="max-w-40" />
        <Textarea data-testid="t" className="min-w-0" />
      </>,
    )
    expect(classes('i')).toContain('w-full')
    expect(classes('s')).toContain('w-full')
    expect(classes('t')).toContain('w-full')
  })

  it('uses only the caller’s width when one is given', () => {
    render(
      <>
        <Input data-testid="i" className="w-44" />
        <Select data-testid="s" className="!h-9 w-auto max-w-48" />
      </>,
    )
    expect(classes('i')).toContain('w-44')
    expect(classes('i')).not.toContain('w-full')
    expect(classes('s')).toContain('w-auto')
    expect(classes('s')).not.toContain('w-full')
  })
})

describe('field font size', () => {
  it('is text-sm by default and at least 16px on touch screens (iOS zooms into smaller inputs)', () => {
    render(
      <>
        <Input data-testid="i" />
        <Select data-testid="s" />
        <Textarea data-testid="t" />
      </>,
    )
    for (const id of ['i', 's', 't']) {
      expect(classes(id)).toContain('text-sm')
      expect(classes(id)).toContain('pointer-coarse:text-[max(1rem,16px)]')
    }
  })

  it('uses only the caller’s size when one is given (Tailwind sorts text-sm after text-2xl and text-base)', () => {
    render(
      <>
        <Input data-testid="big" className="text-2xl" />
        <Input data-testid="base" className="text-base" />
        <Input data-testid="mono" className="font-mono text-[0.8125rem]" />
        <Input data-testid="centered" className="text-center" />
      </>,
    )
    expect(classes('big')).not.toContain('text-sm')
    // 已经够大：触屏上不缩回 16px
    expect(classes('big')).not.toContain('pointer-coarse:text-[max(1rem,16px)]')
    expect(classes('base')).not.toContain('text-sm')
    expect(classes('base')).toContain('pointer-coarse:text-[max(1rem,16px)]')
    expect(classes('mono')).not.toContain('text-sm')
    expect(classes('mono')).toContain('pointer-coarse:text-[max(1rem,16px)]')
    // 对齐不是字号
    expect(classes('centered')).toContain('text-sm')
  })
})

describe('field focus indicator', () => {
  it('keeps the global solid outline (moved inside the control) instead of hiding it', () => {
    render(<Input data-testid="i" />)
    expect(classes('i')).toContain('focus-visible:-outline-offset-2')
    expect(classes('i').some((c) => /outline-none|ring-accent\//.test(c))).toBe(false)
  })
})

describe('Field hint and error', () => {
  it('links the hint to the control', () => {
    render(
      <Field label="Name" htmlFor="name" hint="Shown to others">
        <Input id="name" />
      </Field>,
    )
    const hint = screen.getByText('Shown to others')
    expect(hint).toHaveAttribute('id', 'name-hint')
    expect(hint).toHaveClass('text-fg-muted')
    expect(screen.getByLabelText('Name')).toHaveAttribute('aria-describedby', 'name-hint')
  })

  it('shows the error instead of the hint and links it, after any description the caller gave', () => {
    render(
      <Field label="Name" htmlFor="name" hint="Shown to others" error="Too long">
        <Input id="name" aria-describedby="extra" />
      </Field>,
    )
    expect(screen.queryByText('Shown to others')).toBeNull()
    const error = screen.getByText('Too long')
    expect(error).toHaveAttribute('id', 'name-error')
    expect(error).not.toHaveAttribute('role')
    expect(screen.getByLabelText('Name')).toHaveAttribute('aria-describedby', 'extra name-error')
  })

  it('announces the error only when asked to (errors that appear after a submit)', () => {
    render(
      <Field label="Code" htmlFor="code" error="Wrong code" announce>
        <Textarea id="code" />
      </Field>,
    )
    expect(screen.getByRole('alert')).toHaveTextContent('Wrong code')
  })

  it('without htmlFor still gives the description an id the control points at', () => {
    render(
      <Field label="Level" hint="How much to log">
        <Select aria-label="Level">
          <option>info</option>
        </Select>
      </Field>,
    )
    const hint = screen.getByText('How much to log')
    expect(hint.id).not.toBe('')
    expect(screen.getByRole('combobox')).toHaveAttribute('aria-describedby', hint.id)
  })

  it('a control outside a Field keeps just its own description', () => {
    render(<Input data-testid="i" aria-describedby="own" />)
    expect(screen.getByTestId('i')).toHaveAttribute('aria-describedby', 'own')
  })
})
