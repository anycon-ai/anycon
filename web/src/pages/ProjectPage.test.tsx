import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Project } from '@/protocol'
import { mockAgent, nodeEntry, nodeInfo, project, summary } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

import { ProjectPage } from './ProjectPage'

const NODE = 'n'.repeat(32)
let rpc: FakeRpc

function mount(projects: Project[], name: string, conn: 'ready' | 'peer_offline' = 'ready') {
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, conn, projects, agents: [mockAgent()] }) }, order: [NODE], loaded: true })
  return render(<ProjectPage project={name} />)
}

beforeEach(() => {
  navigate.mockReset()
  rpc = new FakeRpc()
  rpc.handlers['workspace.list'] = () => ({ root: '/workspace', projects: [] })
  setRpc(rpc)
  useSessions.setState({ list: {} })
})
afterEach(() => setRpc(null))

const openMenu = async (user: ReturnType<typeof userEvent.setup>): Promise<void> => {
  await user.click(screen.getByTestId('project-menu'))
}

describe('ProjectPage: linked project', () => {
  const linked = project({ name: 'ext', path: '/home/me/code/ext', kind: 'linked' })

  it('is marked as linked and shows the folder path', () => {
    mount([linked], 'ext')
    expect(screen.getByTestId('project-linked')).toHaveTextContent('Linked')
    expect(screen.getByTestId('project-path')).toHaveTextContent('/home/me/code/ext')
    expect(screen.queryByTestId('project-missing')).toBeNull()
    expect(screen.getByTestId('project-new-session')).toBeInTheDocument()
  })

  it('has no composer on the page: the header button opens the new-session page of this project', async () => {
    const user = userEvent.setup()
    mount([linked], 'ext')
    // 新建会话在单独的空白页，项目页只有会话历史和管理
    expect(screen.queryByTestId('new-session-form')).toBeNull()
    expect(screen.queryByTestId('composer')).toBeNull()
    expect(screen.queryByTestId('composer-input')).toBeNull()
    await user.click(screen.getByTestId('project-new-session'))
    expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/new', params: { node: 'nnnnnnnn' }, search: { project: 'ext' } })
  })

  it('offers “Remove from list” instead of “Move to trash”, and keeps rename', async () => {
    const user = userEvent.setup()
    mount([linked], 'ext')
    await openMenu(user)
    expect(await screen.findByTestId('project-remove')).toHaveTextContent('Remove from list')
    expect(screen.getByRole('menuitem', { name: 'Rename project' })).toBeInTheDocument()
    expect(screen.queryByRole('menuitem', { name: 'Move to trash' })).toBeNull()
  })

  it('confirms with a text saying no files are deleted, then unlinks and returns to the node page', async () => {
    rpc.handlers['workspace.unlink'] = () => ({})
    const user = userEvent.setup()
    mount([linked], 'ext')
    await openMenu(user)
    await user.click(await screen.findByTestId('project-remove'))
    const dialog = await screen.findByTestId('project-remove-dialog')
    expect(dialog).toHaveTextContent('not deleted')
    expect(dialog).toHaveTextContent('/home/me/code/ext')
    // 会话怎么样——同一个目录重新关联回来能继续，这个名字指向别的目录就不能
    expect(dialog).toHaveTextContent('Existing sessions stay in your history')
    expect(dialog).toHaveTextContent('If you link this same folder again they can continue')
    expect(dialog).toHaveTextContent('if this name later points to a different folder, the old sessions cannot continue')
    expect(rpc.methods()).not.toContain('workspace.unlink') // 确认之前什么也不做
    await user.click(within(dialog).getByTestId('project-remove-confirm'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'workspace.unlink')?.params).toEqual({ name: 'ext' }))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node', params: { node: 'nnnnnnnn' } }))
    expect(rpc.methods()).not.toContain('workspace.trash')
  })

  it('cancelling the confirmation does nothing', async () => {
    const user = userEvent.setup()
    mount([linked], 'ext')
    await openMenu(user)
    await user.click(await screen.findByTestId('project-remove'))
    await user.click(within(await screen.findByTestId('project-remove-dialog')).getByRole('button', { name: 'Cancel' }))
    expect(rpc.methods()).toEqual([])
    expect(navigate).not.toHaveBeenCalled()
  })

  it('explains that running sessions block the removal (busy) and stays on the page', async () => {
    rpc.handlers['workspace.unlink'] = () => {
      throw rpcError('busy')
    }
    const user = userEvent.setup()
    mount([linked], 'ext')
    await openMenu(user)
    await user.click(await screen.findByTestId('project-remove'))
    await user.click(within(await screen.findByTestId('project-remove-dialog')).getByTestId('project-remove-confirm'))
    expect(await screen.findByTestId('project-remove-error')).toHaveTextContent('has running sessions')
    expect(navigate).not.toHaveBeenCalled()
    // 对话框还在，处理完之后可以直接重试
    rpc.handlers['workspace.unlink'] = () => ({})
    await user.click(screen.getByTestId('project-remove-confirm'))
    await waitFor(() => expect(navigate).toHaveBeenCalled())
  })
})

describe('ProjectPage: missing linked folder', () => {
  const missing = project({ name: 'gone', path: '/mnt/disk/gone', kind: 'linked', missing: true, modified_at_ms: 0 })

  it('says the folder is not found, disables new sessions and offers only “Remove from list”', async () => {
    const user = userEvent.setup()
    mount([missing], 'gone')
    expect(screen.getByTestId('project-missing')).toHaveTextContent('Folder not found')
    const notice = screen.getByTestId('project-missing-notice')
    expect(notice).toHaveTextContent('/mnt/disk/gone')
    expect(notice).toHaveTextContent('new sessions are turned off')
    expect(screen.queryByTestId('project-new-session')).toBeNull()
    expect(screen.queryByTestId('new-session-form')).toBeNull()
    expect(screen.queryByTestId('composer-input')).toBeNull()

    await openMenu(user)
    expect(await screen.findByTestId('project-remove')).toBeInTheDocument()
    expect(screen.queryByRole('menuitem', { name: 'Rename project' })).toBeNull()
    expect(screen.queryByRole('menuitem', { name: 'Move to trash' })).toBeNull()
  })

  it('the notice has its own remove button that opens the same confirmation', async () => {
    const user = userEvent.setup()
    mount([missing], 'gone')
    await user.click(screen.getByTestId('project-missing-remove'))
    expect(await screen.findByTestId('project-remove-dialog')).toHaveTextContent('Remove “gone” from the list?')
  })
})

describe('ProjectPage: project under the workspace root', () => {
  it('is not marked as linked and keeps “Move to trash”', async () => {
    const user = userEvent.setup()
    mount([project({ name: 'plain' })], 'plain')
    expect(screen.queryByTestId('project-linked')).toBeNull()
    expect(screen.getByTestId('project-new-session')).toBeInTheDocument()
    await openMenu(user)
    expect(await screen.findByRole('menuitem', { name: 'Move to trash' })).toBeInTheDocument()
    expect(screen.queryByTestId('project-remove')).toBeNull()
  })

  it.each([
    ['sessions_running', 'still working or have background tasks'],
    ['worktree_sessions', 'Archive or delete those sessions'],
    ['flow_run', 'A flow run that has not finished'],
    // 旧 daemon 不带原因
    [undefined, 'still in use'],
  ])('says in the dialog why the project cannot move to the trash (%s), and can be retried', async (reason, text) => {
    rpc.handlers['workspace.trash'] = () => {
      throw rpcError('busy', undefined, reason)
    }
    const user = userEvent.setup()
    mount([project({ name: 'plain' })], 'plain')
    await openMenu(user)
    await user.click(await screen.findByTestId('project-trash'))
    const dialog = within(await screen.findByTestId('project-trash-dialog'))
    await user.click(dialog.getByTestId('project-trash-confirm'))
    expect(await dialog.findByTestId('project-trash-error')).toHaveTextContent(text)
    expect(dialog.getByTestId('project-trash-error')).not.toHaveTextContent('busy with a turn')
    expect(navigate).not.toHaveBeenCalled()
    rpc.handlers['workspace.trash'] = () => ({})
    await user.click(dialog.getByTestId('project-trash-confirm'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node', params: { node: 'nnnnnnnn' } }))
  })
})

describe('ProjectPage: files', () => {
  it('has a Files button that opens the read-only file browser on the project', async () => {
    const user = userEvent.setup()
    mount([project({ name: 'plain' })], 'plain')
    expect(screen.getByTestId('project-files')).toHaveTextContent('Files')
    await user.click(screen.getByTestId('project-files'))
    expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/files/$', params: { node: 'nnnnnnnn', _splat: 'plain' } })
  })

  it('works for a linked project too, and is not offered when its folder is missing', () => {
    const { unmount } = mount([project({ name: 'ext', kind: 'linked' })], 'ext')
    expect(screen.getByTestId('project-files')).toBeInTheDocument()
    unmount()
    mount([project({ name: 'gone', kind: 'linked', missing: true })], 'gone')
    expect(screen.queryByTestId('project-files')).toBeNull()
  })
})

describe('ProjectPage: native session import', () => {
  function nativeProject({ conn = 'ready', canFork = true, supported = true }: {
    conn?: 'ready' | 'peer_offline'
    canFork?: boolean
    supported?: boolean
  } = {}) {
    const info = nodeInfo()
    const agent = mockAgent()
    if (!agent.capabilities) throw new Error('missing mock agent capabilities')
    useNodes.setState({
      byId: {
        [NODE]: nodeEntry({
          id: NODE,
          conn,
          projects: [project({ name: 'plain' })],
          info: { ...info, capabilities: { ...info.capabilities, session_import: true } },
          agents: [mockAgent({ capabilities: { ...agent.capabilities, import: supported, fork: canFork } })],
        }),
      },
      order: [NODE],
      loaded: true,
    })
    return render(<ProjectPage project="plain" />)
  }

  it('shows the terminal metadata, sends copy mode, and opens the new session', async () => {
    const user = userEvent.setup()
    rpc.handlers['session.import_list'] = (params) => (params as { cursor?: string }).cursor ? {
      sessions: [{ agent_session_id: 'old', preview: 'Older conversation', imported_session_id: 'sess_taken', updated_ms: 2 }],
    } : {
      sessions: [{ agent_session_id: 'native', title: 'Terminal title', preview: 'First message', updated_ms: Date.now() }],
      next_cursor: 'next',
    }
    rpc.handlers['session.import'] = () => summary({ id: 'sess_imported' })
    nativeProject()
    await user.click(screen.getByTestId('project-native-import'))
    const dialog = within(screen.getByRole('dialog'))
    expect(await dialog.findByText('Terminal title')).toBeInTheDocument()
    expect(dialog.getByText('First message')).toBeInTheDocument()
    expect(dialog.getByText(/cannot detect an open terminal session/)).toBeInTheDocument()
    await user.click(dialog.getByRole('button', { name: 'Load more' }))
    expect(await dialog.findByRole('link', { name: /already in anycon/i })).toHaveAttribute('href', expect.stringContaining('sess_taken'))
    await user.click(dialog.getByText('Terminal title'))
    await user.click(dialog.getByText('Import a copy', { exact: true }))
    await user.click(dialog.getByRole('button', { name: 'Import session' }))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/s/$session', params: { node: 'nnnnnnnn', session: 'sess_imported' } }))
    expect(rpc.calls.find((c) => c.method === 'session.import')?.params).toEqual({
      project: 'plain', agent: 'mock', agent_session_id: 'native', copy: true,
    })
  })

  it('describes unavailable copy support and disables taking over an occupied session', async () => {
    const user = userEvent.setup()
    rpc.handlers['session.import_list'] = () => ({
      sessions: [{ agent_session_id: 'taken', title: 'Already open', imported_session_id: 'sess_taken', updated_ms: 1 }],
    })
    nativeProject({ canFork: false })
    await user.click(screen.getByTestId('project-native-import'))
    await user.click(await screen.findByText('Already open'))
    expect(screen.getByText('This agent does not support forking.')).toBeInTheDocument()
    expect(screen.getByRole('radio', { name: /import a copy/i })).toBeDisabled()
    expect(screen.getByRole('radio', { name: /take over/i })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Import session' })).toBeDisabled()
  })

  it('skips empty pages both on open and when loading more', async () => {
    const user = userEvent.setup()
    rpc.handlers['session.import_list'] = (params) => {
      const { cursor } = params as { cursor?: string }
      if (cursor === 'first') return { sessions: [{ agent_session_id: 'one', title: 'First match', updated_ms: 2 }], next_cursor: 'more' }
      if (cursor === 'last') return { sessions: [{ agent_session_id: 'two', title: 'Next match', updated_ms: 1 }] }
      return { sessions: [], next_cursor: cursor === 'more' ? 'last' : 'first' }
    }
    nativeProject()
    await user.click(screen.getByTestId('project-native-import'))
    expect(await screen.findByText('First match')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Load more' }))
    expect(await screen.findByText('Next match')).toBeInTheDocument()
    expect(screen.getByText('First match')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull()
  })

  it('bounds empty-page requests and offers to continue from the saved cursor', async () => {
    const user = userEvent.setup()
    rpc.handlers['session.import_list'] = (params) => {
      const { cursor } = params as { cursor?: string }
      const page = Number(cursor ?? 0)
      return page < 5 ? { sessions: [], next_cursor: String(page + 1) } : { sessions: [] }
    }
    nativeProject()
    await user.click(screen.getByTestId('project-native-import'))
    expect(await screen.findByText(/No matching sessions in the last few pages/)).toBeInTheDocument()
    expect(rpc.methods().filter((m) => m === 'session.import_list')).toHaveLength(5)
    await user.click(screen.getByRole('button', { name: 'Load more' }))
    expect(await screen.findByText('No terminal sessions in this project directory.')).toBeInTheDocument()
    expect(rpc.calls.filter((c) => c.method === 'session.import_list').at(-1)?.params).toMatchObject({ cursor: '5' })
  })

  it.each([
    { code: 'not_found' as const, message: 'This terminal session was not found in the project directory.' },
    { code: 'agent_unavailable' as const, message: 'This agent could not check terminal sessions. Try again.' },
  ])('explains $code after clicking import', async ({ code, message }) => {
    const user = userEvent.setup()
    rpc.handlers['session.import_list'] = () => ({ sessions: [{ agent_session_id: 'one', title: 'First match', updated_ms: 2 }] })
    rpc.handlers['session.import'] = () => { throw rpcError(code) }
    nativeProject()
    await user.click(screen.getByTestId('project-native-import'))
    await user.click(await screen.findByText('First match'))
    await user.click(screen.getByRole('button', { name: 'Import session' }))
    expect(await screen.findByText(message)).toBeInTheDocument()
  })

  it('explains why a symlinked Claude projects directory cannot be listed', async () => {
    rpc.handlers['session.import_list'] = () => { throw rpcError('agent_unavailable', undefined, 'native_projects_symlink') }
    nativeProject()
    await userEvent.setup().click(screen.getByTestId('project-native-import'))
    expect(await screen.findByRole('alert')).toHaveTextContent('projects directory is a symbolic link')
  })

  it.each([
    { supported: false, conn: 'ready' as const, message: 'This agent does not support importing terminal sessions.', lists: false },
    { supported: true, conn: 'peer_offline' as const, message: 'The node is offline. Reconnect it to list terminal sessions.', lists: false },
    { supported: true, conn: 'ready' as const, message: 'No terminal sessions in this project directory.', lists: true },
  ])('shows $message', async ({ supported, conn, message, lists }) => {
    rpc.handlers['session.import_list'] = () => ({ sessions: [] })
    nativeProject({ supported, conn })
    await userEvent.setup().click(screen.getByTestId('project-native-import'))
    expect(await screen.findByText(message)).toBeInTheDocument()
    expect(rpc.methods().includes('session.import_list')).toBe(lists)
  })
})
