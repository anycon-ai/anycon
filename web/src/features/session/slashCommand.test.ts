import { describe, expect, it } from 'vitest'
import { withCommand } from './slashCommand'

const KNOWN = ['compact', 'goal', 'usage', 'code-review']

describe('withCommand', () => {
  it('puts the command in front of an empty draft', () => {
    expect(withCommand('', 'compact', KNOWN)).toBe('/compact ')
  })
  it('keeps the existing draft after the command', () => {
    expect(withCommand('focus on tests', 'compact', KNOWN)).toBe('/compact focus on tests')
  })
  it('replaces a leading command of the agent instead of stacking', () => {
    expect(withCommand('/usage', 'compact', KNOWN)).toBe('/compact ')
    expect(withCommand('/goal ship it', 'compact', KNOWN)).toBe('/compact ship it')
  })
  it('drops leading whitespace of the draft', () => {
    expect(withCommand('  \n hi', 'goal', KNOWN)).toBe('/goal hi')
    expect(withCommand('  /usage x', 'goal', KNOWN)).toBe('/goal x')
  })
  it('keeps the line break after a replaced command', () => {
    expect(withCommand('/usage\nline two', 'goal', KNOWN)).toBe('/goal \nline two')
  })
  it('keeps a draft that starts with a path or an unknown command', () => {
    expect(withCommand('/tmp is full', 'goal', KNOWN)).toBe('/goal /tmp is full')
    expect(withCommand('/Users/me/a.png fails to open', 'goal', KNOWN)).toBe('/goal /Users/me/a.png fails to open')
    expect(withCommand('/btw what now', 'goal', KNOWN)).toBe('/goal /btw what now')
    expect(withCommand('/ alone', 'goal', KNOWN)).toBe('/goal / alone')
  })
  it('does not treat a prefix of a known command as that command', () => {
    expect(withCommand('/goals are fine', 'compact', KNOWN)).toBe('/compact /goals are fine')
  })
  it('does not touch slashes elsewhere in the draft', () => {
    expect(withCommand('see src/a /b', 'goal', KNOWN)).toBe('/goal see src/a /b')
  })
})
