import { describe, expect, it } from 'vitest'
import { plainOutput } from './taskControl'

describe('plainOutput', () => {
  it('drops colors, cursor moves, titles, links and other control characters', () => {
    expect(plainOutput('\u001b[1;32mok\u001b[0m \u001b[2K\u001b[1Gdone')).toBe('ok done')
    expect(plainOutput('\u001b]0;title\u0007text')).toBe('text')
    expect(plainOutput('\u001b]8;;https://a.example\u001b\\link\u001b]8;;\u001b\\')).toBe('link')
    expect(plainOutput('\u001b(Ba\u001b=b\u0007c\u0000')).toBe('abc')
    expect(plainOutput('a\tb\n')).toBe('a\tb\n')
  })

  it('keeps what a line shows after it was rewritten with carriage returns', () => {
    expect(plainOutput('10%\r50%\r100%\nnext')).toBe('100%\nnext')
    expect(plainOutput('10%\r50%\r')).toBe('50%')
    expect(plainOutput('one\r\ntwo\r\n')).toBe('one\ntwo\n')
  })

  it('leaves plain text alone', () => {
    expect(plainOutput('[32m is not an escape sequence')).toBe('[32m is not an escape sequence')
  })
})
