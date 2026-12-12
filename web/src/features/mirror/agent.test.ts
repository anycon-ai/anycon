import { beforeEach, describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { mockAgent } from '@/test/factories'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { autoModeUnavailable, localizeAgentMode } from './agent'

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

const auto = { id: 'auto', label: 'Auto', risk: 'normal' } as const

describe('localizeAgentMode', () => {
  it('writes the Auto mode of a mirrored agent with the node name, in English and Chinese', async () => {
    const agent = mirroredAgent({ host: { node_id: 'a'.repeat(32), name: 'Builder' } })
    expect(localizeAgentMode(i18n.t.bind(i18n), agent, auto)).toMatchObject({ id: 'auto', label: 'Auto', description: 'The reviewer on Builder approves routine commands; file edits run without asking.' })
    await i18n.changeLanguage('zh')
    expect(localizeAgentMode(i18n.t.bind(i18n), agent, auto)).toMatchObject({ label: '自动', description: 'Builder 上的审查器放行常规命令，改文件不再询问。' })
  })

  it('leaves the modes of a local agent as the agent reports them', () => {
    expect(localizeAgentMode(i18n.t.bind(i18n), mockAgent(), auto)).toEqual(auto)
  })
})

describe('autoModeUnavailable', () => {
  const withAuto = mirroredAgent({ modes: [{ id: 'default', label: 'Default', risk: 'normal' }, { id: 'auto', label: 'Auto', risk: 'normal' }] })
  it('is true only for a mirrored agent whose session is in auto and whose modes no longer list it', () => {
    expect(autoModeUnavailable(mirroredAgent(), 'auto')).toBe(true)
  })
  it('is false while auto is still listed', () => {
    expect(autoModeUnavailable(withAuto, 'auto')).toBe(false)
  })
  it('is false for a local agent, another mode, or no agent', () => {
    expect(autoModeUnavailable(mockAgent(), 'auto')).toBe(false)
    expect(autoModeUnavailable(mirroredAgent(), 'default')).toBe(false)
    expect(autoModeUnavailable(undefined, 'auto')).toBe(false)
  })
})
