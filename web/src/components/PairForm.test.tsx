import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const pair = vi.fn()
vi.mock('@/transport/instance', () => ({
  getClient: () => ({ pair, deviceName: 'Chrome · macOS' }),
}))

import { mockRouter } from '@/test/routerMock'

// 配额用完的说明里有一个去「配额」页的链接（`Link`）
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

import { PairForm } from './PairForm'

beforeEach(() => {
  pair.mockReset()
  pair.mockResolvedValue({ nodeId: 'n'.repeat(32), publicKey: new Uint8Array(32) })
})

describe('PairForm', () => {
  it('formats 8- and 16-character codes while typing', async () => {
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    const input = screen.getByTestId('pair-code-input')
    await user.type(input, '7k3pq2mx')
    expect(input).toHaveValue('7K3P-Q2MX')
    await user.type(input, 'abcd')
    expect(input).toHaveValue('7K3P-Q2MX-ABCD')
    await user.type(input, 'efghjk')
    expect(input).toHaveValue('7K3P-Q2MX-ABCD-EFGH') // 最多 16 位
  })

  it('an incomplete code is not sent: the button stays usable, the box says what a code looks like and gets the focus back', async () => {
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    const input = screen.getByTestId('pair-code-input')
    await user.type(input, '7k3pq2mxabcd') // 12 位不合法
    const submit = screen.getByTestId('pair-submit')
    expect(submit).toBeEnabled()
    await user.click(submit)
    const error = await screen.findByText(/8 or 16 letters and digits|8 位或 16 位/)
    expect(error).toHaveAttribute('role', 'alert')
    expect(input).toHaveAttribute('aria-invalid', 'true')
    expect(input.getAttribute('aria-describedby')).toBe(error.id)
    expect(input).toHaveFocus()
    expect(pair).not.toHaveBeenCalled()
    // 补全之后说明就收起
    await user.type(input, 'efgh')
    expect(screen.queryByText(/8 or 16 letters and digits|8 位或 16 位/)).toBeNull()
    expect(input).not.toHaveAttribute('aria-invalid')
  })

  it('keeps the code box focusable while pairing and puts the focus back in it when pairing fails', async () => {
    const { PairError } = await import('@/transport/client')
    let fail: (e: unknown) => void = () => {}
    pair.mockImplementation(() => new Promise((_resolve, reject) => (fail = reject)))
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    const input = screen.getByTestId('pair-code-input')
    await user.type(input, '7k3pq2mx')
    await user.click(screen.getByTestId('pair-submit'))
    await waitFor(() => expect(input).toHaveAttribute('readonly'))
    expect(input).toBeEnabled()
    act(() => fail(new PairError('not_found')))
    expect(await screen.findByText(/does not exist or has expired|不存在或已过期/)).toBeInTheDocument()
    expect(input).not.toHaveAttribute('readonly')
    expect(input).toHaveFocus()
  })

  it('accepts a whole pairing link pasted into the box and takes the code from its #code= fragment', async () => {
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    const input = screen.getByTestId('pair-code-input')
    await user.click(input)
    await user.paste('https://hub.example.com/pair#code=7k3p-q2mx-abcd-efgh')
    expect(input).toHaveValue('7K3P-Q2MX-ABCD-EFGH')
    expect(screen.getByTestId('pair-submit')).toBeEnabled()
  })

  it('pairs with the typed code on submit', async () => {
    const user = userEvent.setup()
    const onPaired = vi.fn()
    render(<PairForm onPaired={onPaired} />)
    await user.type(screen.getByTestId('pair-code-input'), '7k3pq2mx')
    await user.click(screen.getByTestId('pair-submit'))
    await waitFor(() => expect(onPaired).toHaveBeenCalled())
    expect(pair).toHaveBeenCalledWith('7K3PQ2MX', expect.any(String), expect.any(Function))
  })

  it('shows the "deriving keys" step while the (slow) key derivation runs', async () => {
    pair.mockImplementation((_code: string, _name: string, report: (stage: string) => void) => {
      report('connecting')
      report('deriving')
      return new Promise(() => {}) // 一直停在派生密钥这一步
    })
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    await user.type(screen.getByTestId('pair-code-input'), '7k3pq2mx')
    await user.click(screen.getByTestId('pair-submit'))
    const progress = await screen.findByTestId('pair-progress')
    await waitFor(() => expect(progress).toHaveAttribute('data-phase', 'deriving'))
    expect(progress).toHaveTextContent(/正在派生密钥|Deriving keys/)
  })

  it('a code that came from a link is never submitted automatically: it waits for an explicit confirmation', async () => {
    const user = userEvent.setup()
    const onPaired = vi.fn()
    render(<PairForm initialCode="7K3P-Q2MX-ABCD-EFGH" fromLink onPaired={onPaired} />)
    expect(screen.getByTestId('pair-link-confirm')).toBeInTheDocument()
    expect(screen.getByTestId('pair-link-code')).toHaveTextContent('7K3P-Q2MX-ABCD-EFGH')
    // 给异步副作用一点时间：什么都不该发生
    await new Promise((r) => setTimeout(r, 50))
    expect(pair).not.toHaveBeenCalled()
    await user.click(screen.getByTestId('pair-link-confirm-submit'))
    await waitFor(() => expect(onPaired).toHaveBeenCalled())
    expect(pair).toHaveBeenCalledWith('7K3PQ2MXABCDEFGH', expect.any(String), expect.any(Function))
  })

  it('cancelling the confirmation falls back to the empty manual form', async () => {
    const user = userEvent.setup()
    render(<PairForm initialCode="7K3P-Q2MX" fromLink onPaired={() => {}} />)
    await user.click(screen.getByTestId('pair-link-cancel'))
    expect(screen.queryByTestId('pair-link-confirm')).toBeNull()
    expect(screen.getByTestId('pair-code-input')).toHaveValue('')
    expect(pair).not.toHaveBeenCalled()
  })

  it('shows an explicit error when the stored key of that node changed', async () => {
    const { PairError } = await import('@/transport/client')
    pair.mockRejectedValue(new PairError('key_changed'))
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    await user.type(screen.getByTestId('pair-code-input'), '7k3pq2mx')
    await user.click(screen.getByTestId('pair-submit'))
    expect(await screen.findByText(/先在设置里移除它|Remove it in settings first/)).toBeInTheDocument()
  })
})

describe('PairForm — pair_failed { quota }', () => {
  it('names the limits and links to Settings → Quota', async () => {
    const { PairError } = await import('@/transport/client')
    pair.mockRejectedValueOnce(new PairError('quota'))
    const user = userEvent.setup()
    render(<PairForm onPaired={() => {}} />)
    await user.type(screen.getByTestId('pair-code-input'), '7k3pq2mx')
    await user.click(screen.getByTestId('pair-submit'))
    const link = await screen.findByTestId('quota-link')
    expect(link).toHaveAttribute('href', '/settings/quota')
    expect(link.closest('p')).toHaveTextContent(/limit on devices, nodes or daily pairing attempts/)
    expect(link.closest('p')).toHaveTextContent(/Account settings → Devices/)
  })
})
