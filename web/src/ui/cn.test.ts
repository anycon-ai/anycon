import { describe, expect, it } from 'vitest'
import { cn } from './cn'

const classes = (s: string): string[] => s.split(' ').sort()

describe('cn', () => {
  it('joins parts and skips falsy ones, nested arrays included', () => {
    expect(cn('a', false, null, undefined, ['b', ['c', false]])).toBe('a b c')
  })

  it('lets a later class win over an earlier one of the same kind', () => {
    expect(cn('inline-flex rounded-md h-9 px-4 text-sm', 'rounded-full h-10 w-10 px-0')).toBe('inline-flex text-sm rounded-full h-10 w-10 px-0')
    expect(cn('text-fg-muted', 'text-danger')).toBe('text-danger')
    expect(cn('bg-bg-subtle', 'bg-surface')).toBe('bg-surface')
    expect(cn('text-[0.8125rem]', 'text-sm')).toBe('text-sm')
  })

  it('keeps colour tokens and font sizes apart', () => {
    expect(classes(cn('text-sm text-fg', 'text-fg-muted text-[0.8125rem]'))).toEqual(['text-[0.8125rem]', 'text-fg-muted'])
    expect(classes(cn('text-xs', 'text-fg-subtle'))).toEqual(['text-fg-subtle', 'text-xs'])
    expect(classes(cn('text-accent-text', 'text-[0.75rem]'))).toEqual(['text-[0.75rem]', 'text-accent-text'])
    expect(classes(cn('bg-bg-subtle', 'border-border-strong', 'text-fg'))).toEqual(['bg-bg-subtle', 'border-border-strong', 'text-fg'])
  })

  it('does not let a font size drop an earlier leading-* (Tailwind 4 keeps it)', () => {
    expect(classes(cn('leading-tight', 'text-sm'))).toEqual(['leading-tight', 'text-sm'])
  })

  it('knows the project utilities from index.css', () => {
    // 阴影 token：和别的阴影冲突，和阴影颜色不冲突
    expect(cn('shadow-sm', 'shadow-pop')).toBe('shadow-pop')
    // 安全区内边距：归进同一边的内边距
    expect(cn('pb-2', 'pb-safe-4')).toBe('pb-safe-4')
    expect(cn('pt-safe', 'pt-3')).toBe('pt-3')
    expect(classes(cn('p-4 pl-safe-4 pr-safe-4 pb-safe-4'))).toEqual(['p-4', 'pb-safe-4', 'pl-safe-4', 'pr-safe-4'])
    expect(classes(cn('py-8', 'pb-safe'))).toEqual(['pb-safe', 'py-8'])
    // 随指针类型变的尺寸：和数字档互相覆盖
    expect(cn('h-control', 'h-11')).toBe('h-11')
    expect(cn('h-9', 'h-control-sm')).toBe('h-control-sm')
    expect(cn('size-4', 'size-icon')).toBe('size-icon')
    expect(cn('size-icon', 'size-3')).toBe('size-3')
    expect(classes(cn('h-header min-h-control'))).toEqual(['h-header', 'min-h-control'])
    expect(cn('text-control-sm', 'text-base')).toBe('text-base')
    expect(classes(cn('text-control-sm', 'text-fg-muted'))).toEqual(['text-control-sm', 'text-fg-muted'])
    // 不认识的 class 原样保留
    expect(classes(cn('scroll-thin overflow-auto', 'moment-pop chat-column md'))).toEqual(['chat-column', 'md', 'moment-pop', 'overflow-auto', 'scroll-thin'])
    expect(classes(cn('animate-spin', 'animate-pulse-soft'))).toEqual(['animate-pulse-soft'])
  })

  it('merges per variant: different variants do not override each other', () => {
    const merged = classes(
      cn(
        'h-9 pointer-coarse:h-11 forced-colors:border forced-colors:border-[ButtonText] max-sm:hidden aria-disabled:opacity-50',
        'h-8 opacity-100',
      ),
    )
    expect(merged).toEqual([
      'aria-disabled:opacity-50',
      'forced-colors:border',
      'forced-colors:border-[ButtonText]',
      'h-8',
      'max-sm:hidden',
      'opacity-100',
      'pointer-coarse:h-11',
    ])
    expect(cn('pointer-coarse:h-11', 'pointer-coarse:h-12')).toBe('pointer-coarse:h-12')
  })

  it('the three content widths (max-w-page-*) override other max widths and each other', () => {
    expect(cn('max-w-3xl', 'max-w-page-narrow')).toBe('max-w-page-narrow')
    expect(cn('max-w-page-wide', 'max-w-page-medium')).toBe('max-w-page-medium')
  })
})
