// 「读文件」那一行的图片按钮（web.md § 4.6「读文件的图片」）：只在读图片成功、节点支持时出现；点了经 `session.read_file`
// 按块取，在这一行下面展开，再点收起。
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { FsReadResult, SessionReadFileParams } from '@/protocol'
import { bytesToBase64 } from '@/lib/base64'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import type { ToolBlock } from '../reducer'
import { ToolView } from './Messages'
import { imageMime } from './ToolImage'
import { ToolFilesContext, type ToolFiles } from './toolFilesContext'

const NODE = 'n'.repeat(32)
const FILES: ToolFiles = { nodeId: NODE, sessionId: 'sess_a' }
const CHUNK = 512 * 1024
let rpc: FakeRpc

const png = (n: number): Uint8Array => {
  const a = new Uint8Array(n)
  a.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
  for (let i = 8; i < n; i++) a[i] = i & 0xff
  return a
}

/** 假的 `session.read_file`：按调用 id 给文件，base64 一次一块，照 daemon 的规则。 */
function serve(files: Record<string, Uint8Array>) {
  rpc.handlers['session.read_file'] = (params): FsReadResult => {
    const p = params as SessionReadFileParams
    const all = files[p.tool_call_id]
    if (!all) throw rpcError('not_found')
    const offset = p.offset ?? 0
    const got = all.slice(offset, offset + Math.min(p.max_bytes ?? CHUNK, CHUNK))
    return { text: '', binary: true, truncated: all.length > offset + got.length, bytes: all.length, data_base64: bytesToBase64(got), offset }
  }
}

const reads = (): SessionReadFileParams[] => rpc.calls.filter((c) => c.method === 'session.read_file').map((c) => c.params as SessionReadFileParams)

function block(over: Partial<ToolBlock> = {}): ToolBlock {
  return {
    type: 'tool',
    key: 't1',
    seq: 1,
    ts: 1,
    toolId: 'toolu_1',
    name: 'Read',
    category: 'file_read',
    title: 'Read /tmp/demo-shots/tab0.png',
    input: { file_path: '/tmp/demo-shots/tab0.png' },
    detail: { path: '/tmp/demo-shots/tab0.png' },
    streamed: '',
    result: { output: [{ type: 'image', source: { type: 'base64', media_type: 'image/png', data: '[omitted: 24 bytes of base64]' } }], isError: false },
    ...over,
  }
}

function renderTool(b: ToolBlock, files: ToolFiles | null = FILES) {
  return render(
    <ToolFilesContext.Provider value={files ?? undefined}>
      <ToolView block={b} />
    </ToolFilesContext.Provider>,
  )
}

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
})
afterEach(() => setRpc(null))

describe('image button on file reads', () => {
  it('reads the image of this tool call in chunks on click, shows it below the row, and hides it again', async () => {
    const data = png(CHUNK + 100)
    serve({ toolu_1: data })
    renderTool(block())
    expect(reads()).toEqual([]) // 不点不取
    const toggle = screen.getByTestId('tool-image-toggle')
    expect(toggle).toHaveAttribute('aria-pressed', 'false')
    await userEvent.click(toggle)
    expect(await screen.findByTestId('tool-image')).toHaveAttribute('alt', 'tab0.png')
    expect(toggle).toHaveAttribute('aria-pressed', 'true')
    // 只给调用的 id，不给路径
    expect(reads()).toEqual([
      { session_id: 'sess_a', tool_call_id: 'toolu_1', max_bytes: CHUNK, encoding: 'base64', offset: 0 },
      { session_id: 'sess_a', tool_call_id: 'toolu_1', max_bytes: CHUNK, encoding: 'base64', offset: CHUNK },
    ])
    // 展开图片不展开输出
    expect(screen.queryByTestId('tool-output')).toBeNull()
    await userEvent.click(toggle)
    expect(screen.queryByTestId('tool-image-panel')).toBeNull()
  })

  it('opens the image in the big-image viewer when clicked, with its name, size and a download', async () => {
    serve({ toolu_1: png(2048) })
    renderTool(block())
    await userEvent.click(screen.getByTestId('tool-image-toggle'))
    await screen.findByTestId('tool-image')
    await userEvent.click(screen.getByRole('button', { name: 'Open image tab0.png' }))
    const viewer = await screen.findByTestId('attachment-viewer')
    expect(within(viewer).getByRole('heading', { name: 'tab0.png' })).toBeInTheDocument()
    expect(within(viewer).getByTestId('attachment-viewer-meta')).toHaveTextContent('2.0 KiB')
    expect(within(viewer).getByTestId('attachment-viewer-image')).toHaveAttribute('src', screen.getByTestId('tool-image').getAttribute('src'))
    expect(within(viewer).getByTestId('attachment-download')).toHaveAttribute('download', 'tab0.png')
  })

  it('is there for an image whose name does not look like one when the result carried an image', () => {
    renderTool(block({ detail: { path: '/tmp/shot' }, input: { file_path: '/tmp/shot' } }))
    expect(screen.getByTestId('tool-image-toggle')).toBeInTheDocument()
  })

  it.each([
    ['the node does not support it', block(), null],
    ['the read failed (for example, it was denied)', block({ result: { output: 'denied', isError: true } }), FILES],
    ['the read has not finished', block({ result: undefined }), FILES],
    ['the file is not an image', block({ detail: { path: '/w/a.ts' }, input: { file_path: '/w/a.ts' }, result: { output: 'x', isError: false } }), FILES],
  ])('is not there when %s', (_why, b, files) => {
    renderTool(b, files)
    expect(screen.queryByTestId('tool-image-toggle')).toBeNull()
  })

  it('explains why an image cannot be shown and retries', async () => {
    rpc.handlers['session.read_file'] = () => {
      throw rpcError('invalid', undefined, 'unsupported_type')
    }
    renderTool(block())
    await userEvent.click(screen.getByTestId('tool-image-toggle'))
    expect(await screen.findByTestId('tool-image-error')).toHaveTextContent('not a PNG, JPEG, GIF or WebP image')
    serve({ toolu_1: png(100) })
    await userEvent.click(screen.getByTestId('tool-image-retry'))
    await waitFor(() => expect(screen.getByTestId('tool-image')).toBeInTheDocument())
  })

  it('says when the file is gone', async () => {
    serve({})
    renderTool(block())
    await userEvent.click(screen.getByTestId('tool-image-toggle'))
    expect(await screen.findByTestId('tool-image-error')).toHaveTextContent('no longer on the node')
  })
})

describe('imageMime', () => {
  it('goes by the file header', () => {
    expect(imageMime(png(16))).toBe('image/png')
    expect(imageMime(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe('image/jpeg')
    expect(imageMime(new TextEncoder().encode('GIF89a'))).toBe('image/gif')
    expect(imageMime(new TextEncoder().encode('RIFF\0\0\0\0WEBPVP8 '))).toBe('image/webp')
    expect(imageMime(new TextEncoder().encode('hello'))).toBe('application/octet-stream')
  })
})
