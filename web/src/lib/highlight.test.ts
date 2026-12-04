import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LANG_BY_EXT, LANG_BY_NAME } from '@/features/files/paths'
import {
  clearHighlightCache,
  highlightCode,
  peekHighlight,
  resolveLang,
  setHighlightWorkerForTest,
  type HighlightReply,
  type HighlightRequest,
  type HighlightWorkerLike,
} from './highlight'

describe('highlight languages', () => {
  it('every language the file browser picks by extension or file name can be loaded', () => {
    for (const lang of new Set([...Object.values(LANG_BY_EXT), ...Object.values(LANG_BY_NAME)])) expect(resolveLang(lang), lang).toBe(lang)
  })

  it('knows the common aliases used in Markdown fences', () => {
    expect(resolveLang('ts')).toBe('typescript')
    expect(resolveLang('C++')).toBe('cpp')
    expect(resolveLang('kt')).toBe('kotlin')
    expect(resolveLang('docker')).toBe('dockerfile')
    expect(resolveLang('nope')).toBeNull()
    expect(resolveLang(undefined)).toBeNull()
  })

  it('highlights the languages added for the file browser (each one is a separate lazily loaded module)', async () => {
    for (const [lang, code] of [
      ['c', 'int main(void) { return 0; }'],
      ['cpp', 'std::vector<int> v;'],
      ['java', 'class A { void f() {} }'],
      ['kotlin', 'fun main() {}'],
      ['swift', 'let a = 1'],
      ['ruby', 'def f; end'],
      ['sql', 'SELECT 1 FROM t'],
      ['xml', '<a b="c"/>'],
      ['scss', 'a { b { c: d } }'],
      ['lua', 'local a = 1'],
      ['dockerfile', 'FROM scratch'],
      ['makefile', 'all:\n\techo hi'],
      ['ini', '[a]\nb=c'],
    ] as const) {
      const html = await highlightCode(code, lang)
      expect(html, lang).toContain('class="shiki')
    }
  }, 30_000)
})

describe('highlight cache', () => {
  beforeEach(() => clearHighlightCache())

  it('remembers results by language and code, so a re-mount can render them synchronously', async () => {
    expect(peekHighlight('let a = 1', 'ts')).toBeUndefined()
    const html = await highlightCode('let a = 1', 'ts')
    expect(html).toContain('class="shiki')
    expect(peekHighlight('let a = 1', 'ts')).toBe(html)
    // 别名解析到同一种语言
    expect(peekHighlight('let a = 1', 'typescript')).toBe(html)
    expect(peekHighlight('let a = 1', 'js')).toBeUndefined()
    expect(peekHighlight('let a = 2', 'ts')).toBeUndefined()
  }, 30_000)

  it('a language without highlighting is known right away (null), with nothing to compute', () => {
    expect(peekHighlight('hello', 'nope')).toBeNull()
    expect(peekHighlight('hello', undefined)).toBeNull()
  })

  it('the same code asked for twice at once is highlighted once', async () => {
    const [a, b] = await Promise.all([highlightCode('x = 1', 'python'), highlightCode('x = 1', 'python')])
    expect(a).toBe(b)
  }, 30_000)
})

class FakeWorker implements HighlightWorkerLike {
  static all: FakeWorker[] = []
  onmessage: ((e: MessageEvent<HighlightReply>) => void) | null = null
  onerror: ((e: ErrorEvent) => void) | null = null
  onmessageerror: ((e: MessageEvent) => void) | null = null
  requests: HighlightRequest[] = []
  terminated = false
  constructor() {
    FakeWorker.all.push(this)
  }
  postMessage(msg: HighlightRequest): void {
    this.requests.push(msg)
  }
  terminate(): void {
    this.terminated = true
  }
  reply(r: HighlightReply): void {
    this.onmessage?.(new MessageEvent('message', { data: r }))
  }
  /** 回复第 `i` 个请求：HTML 里带上代码，好核对对上的是哪个。 */
  answer(i: number): void {
    const req = this.requests[i]!
    this.reply({ id: req.id, ok: true, html: `<pre class="shiki">${req.lang}:${req.code}</pre>` })
  }
  fail(): void {
    this.onerror?.(new ErrorEvent('error', { message: 'boom', cancelable: true }))
  }
}

const spawnFake = (): HighlightWorkerLike => new FakeWorker()
const only = (): FakeWorker => {
  expect(FakeWorker.all).toHaveLength(1)
  return FakeWorker.all[0]!
}
/** 让排队的微任务跑完（请求在 `highlightCode` 里的 await 之后才发出）。 */
const flush = () => new Promise<void>((r) => setTimeout(r, 0))

describe('highlight worker', () => {
  beforeEach(() => {
    FakeWorker.all = []
    clearHighlightCache()
    setHighlightWorkerForTest(spawnFake, 5_000)
    vi.spyOn(console, 'warn').mockImplementation(() => {})
  })
  afterEach(() => {
    vi.useRealTimers()
    setHighlightWorkerForTest()
    clearHighlightCache()
  })

  it('starts one worker lazily, reuses it, and matches replies to requests by id', async () => {
    expect(FakeWorker.all).toHaveLength(0)
    const a = highlightCode('a', 'ts')
    const b = highlightCode('b', 'py')
    const c = highlightCode('c', 'rust')
    await flush()
    const w = only()
    expect(w.requests.map((r) => [r.lang, r.code])).toEqual([
      ['typescript', 'a'],
      ['python', 'b'],
      ['rust', 'c'],
    ])
    expect(new Set(w.requests.map((r) => r.id)).size).toBe(3)
    // 乱序回复
    w.answer(2)
    w.answer(0)
    w.answer(1)
    await expect(a).resolves.toBe('<pre class="shiki">typescript:a</pre>')
    await expect(b).resolves.toBe('<pre class="shiki">python:b</pre>')
    await expect(c).resolves.toBe('<pre class="shiki">rust:c</pre>')
    const d = highlightCode('d', 'go')
    await flush()
    expect(only().requests).toHaveLength(4)
    w.answer(3)
    await expect(d).resolves.toContain('go:d')
    expect(w.terminated).toBe(false)
    expect(console.warn).not.toHaveBeenCalled()
  })

  it('answers from the cache without asking the worker, and asks once for identical requests at the same time', async () => {
    const p1 = highlightCode('x = 1', 'python')
    const p2 = highlightCode('x = 1', 'py')
    await flush()
    const w = only()
    expect(w.requests).toHaveLength(1)
    w.answer(0)
    const [h1, h2] = await Promise.all([p1, p2])
    expect(h1).toBe(h2)
    expect(peekHighlight('x = 1', 'python')).toBe(h1)
    await expect(highlightCode('x = 1', 'python')).resolves.toBe(h1)
    expect(w.requests).toHaveLength(1)
  })

  it('a failed highlight is null and not cached; the next request asks again', async () => {
    const p = highlightCode('code', 'ts')
    await flush()
    const w = only()
    w.reply({ id: w.requests[0]!.id, ok: false, stage: 'highlight' })
    await expect(p).resolves.toBeNull()
    expect(peekHighlight('code', 'ts')).toBeUndefined()
    const q = highlightCode('code', 'ts')
    await flush()
    expect(w.requests).toHaveLength(2)
    w.answer(1)
    await expect(q).resolves.toContain('typescript:code')
    // 同一个 Worker 还在用
    expect(FakeWorker.all).toHaveLength(1)
  })

  it('falls back to the main thread when the worker fails to load, and does not use a worker again', async () => {
    const p = highlightCode('let a = 1', 'ts')
    const q = highlightCode('fn main() {}', 'rust')
    await flush()
    const w = only()
    w.fail()
    await expect(p).resolves.toContain('class="shiki')
    await expect(q).resolves.toContain('class="shiki')
    expect(w.terminated).toBe(true)
    expect(console.warn).toHaveBeenCalledTimes(1)
    // 警告里不带代码
    expect(JSON.stringify(vi.mocked(console.warn).mock.calls)).not.toContain('let a = 1')
    await expect(highlightCode('x = 2', 'python')).resolves.toContain('class="shiki')
    expect(FakeWorker.all).toHaveLength(1)
  }, 30_000)

  it('treats a worker whose shiki cannot load like a worker that failed to load', async () => {
    const p = highlightCode('let b = 1', 'ts')
    await flush()
    const w = only()
    w.reply({ id: w.requests[0]!.id, ok: false, stage: 'load' })
    await expect(p).resolves.toContain('class="shiki')
    expect(w.terminated).toBe(true)
    await expect(highlightCode('let c = 1', 'ts')).resolves.toContain('class="shiki')
    expect(FakeWorker.all).toHaveLength(1)
  }, 30_000)

  it('falls back to the main thread when the worker cannot be created', async () => {
    let tries = 0
    setHighlightWorkerForTest(() => {
      tries++
      throw new Error('blocked')
    })
    await expect(highlightCode('let d = 1', 'ts')).resolves.toContain('class="shiki')
    await expect(highlightCode('let e = 1', 'ts')).resolves.toContain('class="shiki')
    expect(tries).toBe(1)
  }, 30_000)

  it('settles every outstanding request when the worker dies mid-request (message error)', async () => {
    const p = highlightCode('let f = 1', 'ts')
    const q = highlightCode('let g = 1', 'ts')
    await flush()
    const w = only()
    w.answer(0)
    await expect(p).resolves.toContain('typescript:let f = 1')
    w.onmessageerror?.(new MessageEvent('messageerror'))
    await expect(q).resolves.toContain('class="shiki')
    expect(w.terminated).toBe(true)
  }, 30_000)

  it('gives up on a wedged worker: outstanding requests resolve null (not on the main thread), and the next request gets a fresh worker', async () => {
    vi.useFakeTimers()
    const p = highlightCode('slow', 'ts')
    const q = highlightCode('queued', 'ts')
    await vi.advanceTimersByTimeAsync(0)
    const w = only()
    expect(w.requests).toHaveLength(2)
    // 每来一条回复重新计时：排在后面的不算超时
    await vi.advanceTimersByTimeAsync(4_000)
    w.answer(0)
    await expect(p).resolves.toContain('typescript:slow')
    await vi.advanceTimersByTimeAsync(4_000)
    expect(w.terminated).toBe(false)
    const settled = expect(q).resolves.toBeNull()
    await vi.advanceTimersByTimeAsync(1_000)
    await settled
    expect(w.terminated).toBe(true)
    expect(peekHighlight('queued', 'ts')).toBeUndefined()
    // 迟到的回复没有影响
    w.answer(1)
    expect(peekHighlight('queued', 'ts')).toBeUndefined()

    const r = highlightCode('queued', 'ts')
    await vi.advanceTimersByTimeAsync(0)
    expect(FakeWorker.all).toHaveLength(2)
    const fresh = FakeWorker.all[1]!
    fresh.answer(0)
    await expect(r).resolves.toContain('typescript:queued')
  })

  it('stops using the worker after it times out twice in a row without answering anything', async () => {
    vi.useFakeTimers()
    const p = highlightCode('one', 'ts')
    await vi.advanceTimersByTimeAsync(5_000)
    await expect(p).resolves.toBeNull()
    expect(console.warn).not.toHaveBeenCalled()
    const q = highlightCode('two', 'ts')
    await vi.advanceTimersByTimeAsync(5_000)
    await expect(q).resolves.toBeNull()
    expect(FakeWorker.all).toHaveLength(2)
    expect(FakeWorker.all.every((w) => w.terminated)).toBe(true)
    expect(console.warn).toHaveBeenCalledTimes(1)
    vi.useRealTimers()
    // 之后在主线程上高亮，不再起 Worker
    await expect(highlightCode('let z = 1', 'ts')).resolves.toContain('class="shiki')
    expect(FakeWorker.all).toHaveLength(2)
  }, 30_000)
})
