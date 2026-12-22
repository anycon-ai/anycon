import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { mockAgent, nodeEntry, project } from '@/test/factories'
import { mirroredAgent, mirrorInfo } from '@/test/fakeMirrorDaemon'
import { mockRouter } from '@/test/routerMock'
import { useNewProject } from '@/stores/newProject'
import { useNodes } from '@/stores/nodes'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

import { NewSessionPage } from './NewSessionPage'

const NODE = 'n'.repeat(32)

beforeEach(() => {
  navigate.mockReset()
  useNewProject.setState({ request: null })
  useNodes.setState({
    byId: {
      [NODE]: nodeEntry({
        id: NODE,
        agents: [mockAgent()],
        projects: [project({ name: 'ok' }), project({ name: 'gone', kind: 'linked', missing: true, modified_at_ms: 0 })],
      }),
    },
    order: [NODE],
    loaded: true,
  })
})

describe('NewSessionPage', () => {
  it('lists a project whose linked folder is missing as disabled, with the reason', async () => {
    const user = userEvent.setup()
    render(<NewSessionPage />)
    expect(screen.getByTestId('new-session-form')).toBeInTheDocument()
    expect(screen.getByTestId('new-session-heading')).toBeInTheDocument()
    // 项目是卡片上方托盘里的下拉：临时会话 + 各个项目，目录不在了的禁用并说明原因
    const trigger = screen.getByTestId('new-session-project')
    expect(screen.getByTestId('composer-context')).toContainElement(trigger)
    expect(screen.getByTestId('composer-context').nextElementSibling).toBe(screen.getByTestId('composer-box'))
    expect(screen.getByTestId('composer-toolbar')).not.toContainElement(trigger)
    expect(trigger).toHaveAttribute('data-value', '')
    await user.click(trigger)
    const missing = await screen.findByTestId('new-session-project-gone')
    expect(missing).toHaveTextContent('gone (folder not found)')
    expect(missing).toHaveAttribute('data-disabled')
    expect(missing).toHaveAttribute('aria-disabled', 'true')
    expect(screen.getByTestId('new-session-project-ok')).not.toHaveAttribute('data-disabled')
    expect(screen.getByTestId('new-session-project-scratch')).toBeInTheDocument()
  })

  it('choosing a project navigates to the new-session route of that project', async () => {
    const user = userEvent.setup()
    render(<NewSessionPage />)
    await user.click(screen.getByTestId('new-session-project'))
    await user.click(await screen.findByTestId('new-session-project-ok'))
    expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ to: '/n/$node/new', search: expect.objectContaining({ project: 'ok' }) }))
  })

  it('ends the project list with “New project…”, which opens the dialog for this node and comes back here', async () => {
    const user = userEvent.setup()
    render(<NewSessionPage />)
    await user.click(screen.getByTestId('new-session-project'))
    await user.click(await screen.findByTestId('new-session-project-new'))
    expect(useNewProject.getState().request).toEqual({ nodeId: NODE, mode: 'empty', then: 'newSession', pickNode: false })
    expect(navigate).not.toHaveBeenCalled()
  })

  it('“New project…” is disabled while the node is offline', async () => {
    const user = userEvent.setup()
    useNodes.getState().patch(NODE, { conn: 'peer_offline' })
    render(<NewSessionPage />)
    await user.click(screen.getByTestId('new-session-project'))
    expect(await screen.findByTestId('new-session-project-new')).toHaveAttribute('aria-disabled', 'true')
  })

  it('shows the selected project in the picker and in the heading', () => {
    render(<NewSessionPage project="ok" />)
    expect(screen.getByTestId('new-session-project')).toHaveAttribute('data-value', 'ok')
    expect(screen.getByTestId('new-session-heading')).toHaveTextContent('ok')
  })

  it('does not offer the form for a missing project', () => {
    render(<NewSessionPage project="gone" />)
    expect(screen.getByTestId('project-missing-notice')).toBeInTheDocument()
    expect(screen.queryByTestId('new-session-form')).toBeNull()
  })
})

describe('mirror agent in a new session', () => {
  it('shows the advertised label once, disables unavailable mirror choices, and uses the reported modes', async () => {
    const user = userEvent.setup()
    const agent = mirroredAgent({ label: 'Codex · <Builder>', host: { node_id: 'builder', name: '<Builder>' } })
    const blocked = [
      ['host_offline', 'The node hosting this agent is offline.'],
      ['link_revoked', 'The node hosting this agent revoked or no longer accepts this node’s mirror connection. Set up the connection again.'],
      ['source_paused', 'The node hosting this agent paused the connection.'],
      ['target_off', 'This node has turned off using agents from other nodes.'],
      ['agent_not_ready', 'Sign in on the other node'],
    ] as const
    useNodes.getState().patch(NODE, {
      info: mirrorInfo({ capabilities: { ...mirrorInfo().capabilities, blobs: true, file_attachments: true } }),
      agents: [
        mockAgent(), agent,
        ...blocked.map(([code]) => mirroredAgent({ id: code, label: `Codex · ${code}`, status: 'error', issue: { code, message: 'Sign in on the other node' } })),
      ],
    })
    render(<NewSessionPage />)
    const trigger = screen.getByTestId('option-model')
    await user.click(trigger)
    for (const [code, text] of blocked) {
      const option = screen.getByTestId(`option-agent-${code}`)
      expect(option).toHaveAttribute('aria-disabled', 'true')
      expect(option).toHaveTextContent(text)
      // 触屏没有悬停提示：点了在右边写原因，选中的不变
      await user.click(option)
      expect(screen.getByTestId('option-agent-problem')).toHaveTextContent(text)
      expect(trigger).toHaveAttribute('data-agent', 'mock')
    }
    const option = screen.getByTestId(`option-agent-${agent.id}`)
    expect(option).toHaveTextContent('Codex · <Builder>')
    expect(within(option).getByText('Mirror')).toBeInTheDocument()
    expect(option.querySelector('builder')).toBeNull()
    await user.click(option)
    expect(trigger).toHaveAttribute('data-agent', agent.id)
    expect(screen.queryByTestId('option-agent-problem')).toBeNull()
    expect(screen.getByTestId('option-agent-panel')).toHaveTextContent('Codex · <Builder>')
    await user.keyboard('{Escape}')
    expect(screen.getByTestId('mirror-agent-location')).toHaveTextContent('The agent for this session runs on <Builder>. Files and commands are handled on this node.')
    const mode = screen.getByTestId('option-mode')
    expect(mode).toHaveAttribute('data-value', 'default')
    await user.click(mode)
    expect(screen.getByTestId('option-mode-default')).toHaveTextContent('Ask each time before changing files or running a command.')
    expect(screen.getByTestId('option-mode-accept_edits')).toHaveTextContent('Accept edits automatically')
    expect(screen.getByTestId('option-mode-bypass')).toHaveTextContent('Allow everything')
    expect(screen.queryByTestId('option-mode-yolo')).toBeNull()
    await user.click(screen.getByTestId('option-mode-accept_edits'))
    expect(mode).toHaveAttribute('data-value', 'accept_edits')
  })
})
