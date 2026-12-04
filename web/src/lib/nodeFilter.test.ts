// 外壳的「当前节点」（spec/web.md § 3.1）：节点下拉里的「节点首页」「节点设置」指哪台。
import { describe, expect, it } from 'vitest'
import { activeNodeOf } from './nodeFilter'

const ORDER = ['m4', 'yahaha', 'win11', 'muhaha']

describe('activeNodeOf', () => {
  it('is the page’s node when the page is on one, ticked or not', () => {
    expect(activeNodeOf('win11', 'yahaha', ['muhaha'], ORDER)).toBe('win11')
  })

  it('off a node page, is the last opened node when it is ticked', () => {
    expect(activeNodeOf(undefined, 'yahaha', ['yahaha', 'muhaha'], ORDER)).toBe('yahaha')
  })

  it('off a node page, is the first ticked node when the last opened one is not ticked: one ticked node means the menu points at it', () => {
    expect(activeNodeOf(undefined, 'yahaha', ['muhaha'], ORDER)).toBe('muhaha')
    expect(activeNodeOf(undefined, null, ['win11', 'muhaha'], ORDER)).toBe('win11')
  })

  it('is nothing when there are no nodes', () => {
    expect(activeNodeOf(undefined, null, [], [])).toBeUndefined()
  })
})
