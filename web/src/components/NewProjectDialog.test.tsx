import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { BrowseEntry, Project, WorkspaceBrowseParams, WorkspaceBrowseResult, WorkspaceLinkParams, WorkspaceRootInfo } from '@/protocol'
import { nodeEntry, nodeInfo, project } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNewProject } from '@/stores/newProject'
import { useNodes } from '@/stores/nodes'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

import { NewProjectDialog, type NewProjectMode } from './NewProjectDialog'
import { NewProjectHost } from './NewProjectHost'
import { chooseOption, optionsOf, waitForOption } from '@/test/select'

const NODE = 'n'.repeat(32)
const HOME = '/home/me'
const dir = (name: string, over: Partial<BrowseEntry> = {}): BrowseEntry => ({ name, path: `${HOME}/${name}`, git: false, linkable: true, ...over })

let rpc: FakeRpc
let links: WorkspaceLinkParams[]

function browseHome(entries: BrowseEntry[]): void {
  rpc.handlers['workspace.browse'] = (params) => {
    const p = params as WorkspaceBrowseParams
    const path = p.path ?? HOME
    if (path !== HOME) throw rpcError('not_found')
    return { path: HOME, parent: null, roots: [HOME], linkable: false, project: null, entries } satisfies WorkspaceBrowseResult
  }
}

beforeEach(() => {
  navigate.mockReset()
  rpc = new FakeRpc()
  links = []
  rpc.handlers['workspace.list'] = () => ({ root: '/workspace', projects: [] })
  rpc.handlers['workspace.link'] = (params) => {
    const p = params as WorkspaceLinkParams
    links.push(p)
    return project({ name: p.name ?? 'x', path: p.path, kind: 'linked' }) satisfies Project
  }
  browseHome([dir('code'), dir('.dotdir', { git: true }), dir('taken', { linkable: false, project: 'taken-project' })])
  setRpc(rpc)
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, projects: [project({ name: 'app' })] }) }, order: [NODE], loaded: true })
})
afterEach(() => setRpc(null))

/** 节点是不是带「Web UI 里改节点设置」的能力（`preview_ports_admin` / `judge_backends`）：旧 daemon 没有，说明里要指向配置文件。 */
function setManaged(managed: boolean): void {
  const info = nodeInfo()
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, info: { ...info, capabilities: { ...info.capabilities, preview_ports_admin: managed } } }) }, order: [NODE], loaded: true })
}

function mount(initialMode: NewProjectMode = 'existing') {
  const onOpenChange = vi.fn()
  render(<NewProjectDialog nodeId={NODE} open onOpenChange={onOpenChange} initialMode={initialMode} />)
  return { onOpenChange }
}

describe('NewProjectDialog: existing folder', () => {
  it('opens straight on the picker when asked to, and the other two ways are one click away', async () => {
    mount('existing')
    expect(await screen.findByTestId('folder-picker')).toBeInTheDocument()
    expect(screen.getByTestId('project-new-mode-existing')).toHaveAttribute('data-state', 'on')
    expect(screen.getByTestId('project-new-mode-empty')).toHaveAttribute('data-state', 'off')
    // 没选目录之前不能提交，名称框也不可用
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    expect(screen.getByTestId('project-new-submit')).toHaveTextContent('Link folder')
    expect(screen.getByTestId('project-link-name')).toBeDisabled()
    expect(screen.getByTestId('folder-selected')).toHaveTextContent('No folder selected yet')
  })

  it('does not browse the node until the existing-folder way is shown', async () => {
    const user = userEvent.setup()
    mount('empty')
    expect(rpc.methods()).not.toContain('workspace.browse')
    await user.click(screen.getByTestId('project-new-mode-existing'))
    expect(await screen.findByTestId('folder-picker')).toBeInTheDocument()
    expect(rpc.methods()).toContain('workspace.browse')
  })

  it('defaults the name to the folder name, lets the user change it, links, and goes to the project page', async () => {
    const user = userEvent.setup()
    const { onOpenChange } = mount()
    await screen.findByTestId('folder-list')
    const code = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
    await user.click(within(code).getByTestId('folder-select'))
    expect(screen.getByTestId('folder-selected')).toHaveTextContent(`${HOME}/code`)
    const name = screen.getByTestId('project-link-name')
    expect(name).toBeEnabled()
    expect(name).toHaveValue('code')
    expect(screen.getByTestId('project-new-submit')).toBeEnabled()

    await user.clear(name)
    await user.type(name, 'my-code')
    await user.click(screen.getByTestId('project-new-submit'))

    await waitFor(() => expect(links).toEqual([{ path: `${HOME}/code`, name: 'my-code' }]))
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false))
    // 跳到项目页用的是 daemon 返回的 Project.name
    expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/p/$project', params: { node: 'nnnnnnnn', project: 'my-code' } })
    // 项目列表被刷新（workspace.changed 也会来，这里是不依赖它的保险）
    expect(rpc.methods()).toContain('workspace.list')
  })

  it('does not overwrite a name the user typed when another folder is picked, but follows the folder name otherwise', async () => {
    const user = userEvent.setup()
    browseHome([dir('code'), dir('notes')])
    mount()
    await screen.findByTestId('folder-list')
    const pick = async (n: string): Promise<void> => {
      const r = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === n)!
      await user.click(within(r).getByTestId('folder-select'))
    }
    await pick('code')
    expect(screen.getByTestId('project-link-name')).toHaveValue('code')
    await pick('notes')
    expect(screen.getByTestId('project-link-name')).toHaveValue('notes')
    await user.clear(screen.getByTestId('project-link-name'))
    await user.type(screen.getByTestId('project-link-name'), 'mine')
    await pick('code')
    expect(screen.getByTestId('project-link-name')).toHaveValue('mine')
  })

  it('strips the leading dot of a hidden folder for the default name (a project name cannot start with one)', async () => {
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('folder-list')
    const dot = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === '.dotdir')!
    await user.click(within(dot).getByTestId('folder-select'))
    expect(screen.getByTestId('project-link-name')).toHaveValue('dotdir')
  })

  it('refuses a name that is invalid or already used by a project, before asking the node', async () => {
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('folder-list')
    const code = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
    await user.click(within(code).getByTestId('folder-select'))
    const name = screen.getByTestId('project-link-name')

    await user.clear(name)
    await user.type(name, 'app') // 项目列表里已经有 app
    expect(screen.getByText('A project with this name already exists.')).toBeInTheDocument()
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()

    await user.clear(name)
    await user.type(name, 'a/b')
    expect(screen.getByText(/cannot be empty, contain/)).toBeInTheDocument()
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()

    await user.clear(name)
    await user.type(name, 'fresh')
    expect(screen.queryByText(/cannot be empty, contain/)).toBeNull()
    expect(screen.getByTestId('project-new-submit')).toBeEnabled()
    expect(links).toEqual([])
  })

  describe('local duplicate check (NFC, case-insensitive where the node’s filesystem is)', () => {
    const setNode = (platform: string | undefined, names: string[]): void =>
      useNodes.setState({
        byId: { [NODE]: nodeEntry({ id: NODE, projects: names.map((name) => project({ name })), info: platform ? ({ platform, capabilities: {} } as never) : undefined }) },
        order: [NODE],
        loaded: true,
      })
    const pickCodeAndName = async (user: ReturnType<typeof userEvent.setup>, name: string): Promise<void> => {
      await screen.findByTestId('folder-list')
      const code = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
      await user.click(within(code).getByTestId('folder-select'))
      const input = screen.getByTestId('project-link-name')
      await user.clear(input)
      await user.type(input, name)
    }

    it('counts the NFC and NFD spellings of a name as the same, on any node', async () => {
      setNode('linux-x86_64', ['Caf\u00e9'])
      const user = userEvent.setup()
      mount()
      await pickCodeAndName(user, 'Cafe\u0301')
      expect(screen.getByText('A project with this name already exists.')).toBeInTheDocument()
      expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    })

    it.each(['macos-aarch64', 'windows-x86_64'])('refuses a name that differs only in case on %s (case-insensitive filesystem)', async (platform) => {
      setNode(platform, ['proj'])
      const user = userEvent.setup()
      mount()
      await pickCodeAndName(user, 'PROJ')
      expect(screen.getByText(/Another project is named “proj”\. Names that differ only in case count as the same name/)).toBeInTheDocument()
      expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    })

    it('only warns about a case-only difference on a Linux node (the filesystem is usually case-sensitive), and still lets the node decide', async () => {
      setNode('linux-x86_64', ['proj'])
      const user = userEvent.setup()
      mount()
      await pickCodeAndName(user, 'PROJ')
      expect(screen.getByText(/On a case-insensitive filesystem/)).toBeInTheDocument()
      expect(screen.getByTestId('project-new-submit')).toBeEnabled()
      await user.click(screen.getByTestId('project-new-submit'))
      await waitFor(() => expect(links).toEqual([{ path: `${HOME}/code`, name: 'PROJ' }]))
    })

    it('rejects a name with a backslash or a control character before asking the node', async () => {
      const user = userEvent.setup()
      mount()
      await pickCodeAndName(user, 'a\\b')
      expect(screen.getByText(/cannot be empty, contain/)).toBeInTheDocument()
      expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    })
  })

  it.each([
    ['forbidden', /does not allow linking that folder/],
    ['exists', /already used by another project, or this folder is already linked/],
    ['invalid', /cannot be linked/],
    ['not_found', /no longer exists/],
  ] as const)('shows a specific message when the node answers %s, and stays open', async (code, message) => {
    rpc.handlers['workspace.link'] = () => {
      throw rpcError(code)
    }
    const user = userEvent.setup()
    const { onOpenChange } = mount()
    await screen.findByTestId('folder-list')
    const code_ = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
    await user.click(within(code_).getByTestId('folder-select'))
    await user.click(screen.getByTestId('project-new-submit'))
    expect(await screen.findByTestId('project-new-error')).toHaveTextContent(message)
    expect(onOpenChange).not.toHaveBeenCalled()
    expect(navigate).not.toHaveBeenCalled()
    expect(screen.getByTestId('project-new-submit')).toBeEnabled() // 可以改名字重试
  })

  it('explains a forbidden link with every reason it can have (range, hidden, system folders, anycon’s own folders)', async () => {
    setManaged(true)
    rpc.handlers['workspace.link'] = () => {
      throw rpcError('forbidden')
    }
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('folder-list')
    const code = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
    await user.click(within(code).getByTestId('folder-select'))
    await user.click(screen.getByTestId('project-new-submit'))
    const err = await screen.findByTestId('project-new-error')
    for (const part of ['node settings → Workspace', 'hidden', 'system or credentials folder', 'workspace or data folders']) expect(err).toHaveTextContent(part)
  })

  it('an older node: a forbidden link and an empty link_roots point at the config file, not at settings it does not have', async () => {
    setManaged(false)
    rpc.handlers['workspace.link'] = () => {
      throw rpcError('forbidden')
    }
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('folder-list')
    const code = screen.getAllByTestId('folder-entry').find((e) => e.getAttribute('data-name') === 'code')!
    await user.click(within(code).getByTestId('folder-select'))
    await user.click(screen.getByTestId('project-new-submit'))
    const err = await screen.findByTestId('project-new-error')
    expect(err).toHaveTextContent('workspace.link_roots')
    expect(err).not.toHaveTextContent('node settings')
  })

  it('an older node: the unavailable card names link_roots and offers no link to settings', async () => {
    setManaged(false)
    rpc.handlers['workspace.browse'] = () => {
      throw rpcError('forbidden')
    }
    mount()
    const card = await screen.findByTestId('folder-picker-unavailable')
    expect(card).toHaveTextContent('link_roots')
    expect(card).not.toHaveTextContent('node settings')
    expect(screen.queryByTestId('folder-picker-settings-link')).toBeNull()
  })

  it('marks the way as unavailable and explains why when the node has no link_roots', async () => {
    setManaged(true)
    rpc.handlers['workspace.browse'] = () => {
      throw rpcError('forbidden')
    }
    const user = userEvent.setup()
    mount()
    const card = await screen.findByTestId('folder-picker-unavailable')
    expect(card).toHaveTextContent('node settings → Workspace')
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    expect(screen.queryByTestId('project-link-name')).toBeNull()
    // 这一项带锁和说明；另外两种方式照常能用
    expect(screen.getByTestId('project-new-mode-existing')).toHaveAttribute('title', 'Turned off on this node')
    await user.click(screen.getByTestId('project-new-mode-empty'))
    await user.type(screen.getByTestId('project-new-name'), 'x')
    expect(screen.getByTestId('project-new-submit')).toBeEnabled()
  })

  it('keeps the empty-project and clone ways working', async () => {
    rpc.handlers['workspace.create'] = () => ({})
    const user = userEvent.setup()
    mount('empty')
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/p/$project', params: { node: 'nnnnnnnn', project: 'fresh' } }))
    expect(rpc.calls.find((c) => c.method === 'workspace.create')?.params).toEqual({ name: 'fresh', git_init: true })
  })

  it('opens on the clone way when asked to', () => {
    mount('clone')
    expect(screen.getByTestId('project-clone-url')).toBeInTheDocument()
    expect(screen.getByTestId('project-new-submit')).toHaveTextContent('Clone')
  })

  it('clone progress: a labelled progress bar, with the current step as text outside it (a progress bar’s children are not read)', async () => {
    rpc.handlers['workspace.clone'] = () => ({ job_id: 'job1' })
    const user = userEvent.setup()
    mount('clone')
    await user.type(screen.getByTestId('project-clone-url'), 'https://example.com/org/repo.git')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(rpc.calls.some((c) => c.method === 'workspace.clone')).toBe(true))
    act(() => useNodes.getState().jobProgress(NODE, { id: 'job1', stage: 'receiving', percent: 42, log: 'Receiving objects: 42%' }))
    const bar = await screen.findByRole('progressbar', { name: /cloning/i })
    expect(bar).toHaveAttribute('aria-valuenow', '42')
    expect(bar).toHaveAccessibleDescription('Receiving objects: 42%')
    expect(bar).not.toHaveTextContent(/./)
    expect(screen.getByTestId('clone-progress-text')).toHaveTextContent('Receiving objects: 42%')
    // 不知道百分比：不确定进度
    act(() => useNodes.getState().jobProgress(NODE, { id: 'job1', stage: 'resolving', percent: null, log: null }))
    expect(screen.getByRole('progressbar', { name: /cloning/i })).not.toHaveAttribute('aria-valuenow')
    expect(screen.getByTestId('clone-progress-text')).toHaveTextContent('resolving')
  })
})

describe('NewProjectDialog: opened from anywhere (sidebar, palette, new-session page)', () => {
  const NODE_B = 'b'.repeat(32)

  beforeEach(() => {
    rpc.handlers['workspace.create'] = () => ({})
    useNewProject.setState({ request: null })
  })

  it('from the new-session page: goes back there with the new project selected', async () => {
    const user = userEvent.setup()
    render(<NewProjectDialog nodeId={NODE} open onOpenChange={vi.fn()} then="newSession" />)
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/new', params: { node: 'nnnnnnnn' }, search: { project: 'fresh' } }))
  })

  it('lets the user pick another node, and creates the project there', async () => {
    const user = userEvent.setup()
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'laptop' }), [NODE_B]: nodeEntry({ id: NODE_B, name: 'mini' }) }, order: [NODE, NODE_B], loaded: true })
    render(<NewProjectHost />)
    act(() => useNewProject.getState().open({ nodeId: NODE, mode: 'empty', then: 'project', pickNode: true }))
    const picker = await screen.findByTestId('project-new-node')
    expect(picker).toHaveAttribute('data-value', NODE)
    await chooseOption(user, picker, NODE_B)
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/p/$project', params: { node: 'bbbbbbbb', project: 'fresh' } }))
    expect(rpc.calls.find((c) => c.method === 'workspace.create')?.nodeId).toBe(NODE_B)
    expect(useNewProject.getState().request).toBeNull()
  })

  it('has no node picker when the caller fixes the node, or with only one node', async () => {
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE }), [NODE_B]: nodeEntry({ id: NODE_B }) }, order: [NODE, NODE_B], loaded: true })
    render(<NewProjectHost />)
    act(() => useNewProject.getState().open({ nodeId: NODE, mode: 'empty', then: 'newSession', pickNode: false }))
    await screen.findByTestId('project-new-name')
    expect(screen.queryByTestId('project-new-node')).toBeNull()
  })

  it('cannot create on an offline node, and says why', async () => {
    const user = userEvent.setup()
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'laptop' }), [NODE_B]: nodeEntry({ id: NODE_B, name: 'mini', conn: 'peer_offline' }) }, order: [NODE, NODE_B], loaded: true })
    render(<NewProjectDialog nodeId={NODE_B} open onOpenChange={vi.fn()} onNodeChange={vi.fn()} />)
    expect(screen.getByTestId('project-new-unavailable')).toHaveTextContent(/offline/)
    await waitForOption(user, screen.getByTestId('project-new-node'), 'mini (unavailable)')
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()
  })
})

describe('NewProjectDialog: more than one workspace root', () => {
  const MAIN = '/home/me/anycon'
  const EXT = '/mnt/ext/projects'
  const GONE = '/mnt/unplugged'
  const roots = (...extra: WorkspaceRootInfo[]): WorkspaceRootInfo[] => [{ path: MAIN, primary: true, available: true }, ...extra]
  const withRoots = (list: WorkspaceRootInfo[]): void => {
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, info: nodeInfo({ workspace_roots: list }) }) }, order: [NODE], loaded: true })
  }
  const optionTexts = async () => (await optionsOf(userEvent, screen.getByTestId('project-new-root'))).map((o) => o.label)
  const params = (method: string) => rpc.calls.find((c) => c.method === method)?.params

  beforeEach(() => {
    rpc.handlers['workspace.create'] = () => ({})
    rpc.handlers['workspace.clone'] = () => ({ job_id: 'job1' })
  })

  it('has no location choice on a node with a single root (nothing changes on the wire either)', async () => {
    const user = userEvent.setup()
    withRoots(roots())
    mount('empty')
    expect(screen.queryByTestId('project-new-root')).toBeNull()
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(params('workspace.create')).toBeDefined())
    expect(params('workspace.create')).toEqual({ name: 'fresh', git_init: true })
    expect(params('workspace.create')).not.toHaveProperty('root')
  })

  it('is also hidden on a node that predates workspace_roots', () => {
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, info: nodeInfo() }) }, order: [NODE], loaded: true })
    mount('empty')
    expect(screen.queryByTestId('project-new-root')).toBeNull()
  })

  it('offers every root with the primary one selected, and does not send `root` while it stays selected', async () => {
    const user = userEvent.setup()
    withRoots(roots({ path: EXT, primary: false, available: true }))
    mount('empty')
    expect(screen.getByTestId('project-new-root')).toHaveAttribute('data-value', MAIN)
    expect(await optionTexts()).toEqual([`${MAIN} (default)`, EXT])
    await user.type(screen.getByTestId('project-new-name'), 'fresh')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(params('workspace.create')).toBeDefined())
    expect(params('workspace.create')).toEqual({ name: 'fresh', git_init: true })
  })

  it('creates an empty project in the chosen root', async () => {
    const user = userEvent.setup()
    withRoots(roots({ path: EXT, primary: false, available: true }))
    mount('empty')
    await chooseOption(user, screen.getByTestId('project-new-root'), EXT)
    await user.type(screen.getByTestId('project-new-name'), 'far')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/n/$node/p/$project', params: { node: 'nnnnnnnn', project: 'far' } }))
    expect(params('workspace.create')).toEqual({ name: 'far', git_init: true, root: EXT })
  })

  it('clones into the chosen root', async () => {
    const user = userEvent.setup()
    withRoots(roots({ path: EXT, primary: false, available: true }))
    mount('clone')
    await chooseOption(user, screen.getByTestId('project-new-root'), EXT)
    await user.type(screen.getByTestId('project-clone-url'), 'https://example.com/org/repo.git')
    await user.click(screen.getByTestId('project-new-submit'))
    await waitFor(() => expect(params('workspace.clone')).toBeDefined())
    expect(params('workspace.clone')).toEqual({ url: 'https://example.com/org/repo.git', root: EXT })
  })

  it('does not show the choice for an existing folder (a linked folder is not put in any root)', async () => {
    const user = userEvent.setup()
    withRoots(roots({ path: EXT, primary: false, available: true }))
    mount('empty')
    expect(screen.getByTestId('project-new-root')).toBeInTheDocument()
    await user.click(screen.getByTestId('project-new-mode-existing'))
    expect(await screen.findByTestId('folder-picker')).toBeInTheDocument()
    expect(screen.queryByTestId('project-new-root')).toBeNull()
    await user.click(screen.getByTestId('project-new-mode-clone'))
    expect(screen.getByTestId('project-new-root')).toBeInTheDocument()
  })

  it('lists a root that is not mounted as unavailable and cannot be picked', async () => {
    withRoots(roots({ path: GONE, primary: false, available: false }))
    mount('empty')
    expect(await optionTexts()).toEqual([`${MAIN} (default)`, `${GONE} (unavailable)`])
    expect((await waitForOption(userEvent, screen.getByTestId('project-new-root'), `${GONE} (unavailable)`)).disabled).toBe(true)
    expect(screen.getByTestId('project-new-root')).toHaveAttribute('data-value', MAIN)
  })

  it('cannot submit while the selected root is unavailable (the primary root vanished), and says why', async () => {
    const user = userEvent.setup()
    withRoots([{ path: MAIN, primary: true, available: false }, { path: EXT, primary: false, available: true }])
    mount('empty')
    await user.type(screen.getByTestId('project-new-name'), 'x')
    expect(screen.getByTestId('project-new-submit')).toBeDisabled()
    expect(screen.getByText(/not available on the node/)).toBeInTheDocument()
    // 换到一个可用的根就好了
    await chooseOption(user, screen.getByTestId('project-new-root'), EXT)
    expect(screen.getByTestId('project-new-submit')).toBeEnabled()
  })

  it('goes back to the primary root when the dialog is reopened or the node changes', async () => {
    const user = userEvent.setup()
    withRoots(roots({ path: EXT, primary: false, available: true }))
    const { rerender } = render(<NewProjectDialog nodeId={NODE} open onOpenChange={vi.fn()} initialMode="empty" />)
    await chooseOption(user, screen.getByTestId('project-new-root'), EXT)
    rerender(<NewProjectDialog nodeId={NODE} open={false} onOpenChange={vi.fn()} initialMode="empty" />)
    rerender(<NewProjectDialog nodeId={NODE} open onOpenChange={vi.fn()} initialMode="empty" />)
    expect(screen.getByTestId('project-new-root')).toHaveAttribute('data-value', MAIN)
  })
})
