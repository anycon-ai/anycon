import { afterEach, describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { describeError, describeErrorIn } from '@/lib/errors'
import { rpcError } from '@/test/fakeRpc'
import { describeArchiveError, describeGitError } from './errors'

const t = i18n.t.bind(i18n)
afterEach(() => i18n.changeLanguage('en'))

describe('a folder on the node that cannot be reached', () => {
  const disk = rpcError('busy', undefined, 'disk_not_responding')
  const denied = rpcError('forbidden', undefined, 'permission_denied')

  it('is explained by its reason wherever `busy` / `forbidden` has another meaning', () => {
    for (const text of [describeError(disk, t), describeErrorIn(disk, t, 'project.removeErrors'), describeGitError(disk, t), describeArchiveError(disk, t)]) {
      expect(text).toContain('A folder on the node is not responding')
    }
    for (const text of [describeError(denied, t), describeErrorIn(denied, t, 'files.errors'), describeErrorIn(denied, t, 'folderPicker.errors', 'Managed')]) {
      expect(text).toContain('Privacy & Security')
    }
  })

  it('leaves `busy` and `forbidden` without such a reason to each action', () => {
    expect(describeGitError(rpcError('busy'), t)).toBe('The agent is busy with a turn. Try again when it finishes.')
    expect(describeArchiveError(rpcError('busy'), t)).toBe(t('info.archiveBusy'))
    expect(describeErrorIn(rpcError('busy'), t, 'project.removeErrors')).toContain('running sessions')
    expect(describeErrorIn(rpcError('forbidden'), t, 'folderPicker.errors')).toContain('workspace.link_roots')
  })

  it('the general `busy` does not name the agent: updates and exports answer it too', async () => {
    expect(describeError(rpcError('busy'), t)).not.toMatch(/agent|turn/i)
    await i18n.changeLanguage('zh')
    expect(describeError(rpcError('busy'), t)).toBe('节点上有别的操作正在进行，等它结束再试。')
    expect(describeError(disk, t)).toContain('节点上的目录没有响应')
  })
})
