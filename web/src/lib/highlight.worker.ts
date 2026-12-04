// 高亮 Worker（见 highlight.ts）：长期存在，自己加载一份 shiki 和用到的语法，按请求 id 回复高亮结果。
// 回复里不带错误信息：错误文字可能夹带被高亮的代码。
import type { HighlighterCore } from 'shiki/core'
import type { HighlightReply, HighlightRequest } from './highlight'
import { getHighlighter, highlightWith } from './highlightEngine'

interface WorkerScope {
  onmessage: ((e: MessageEvent<HighlightRequest>) => void) | null
  postMessage(msg: HighlightReply): void
}

const scope = self as unknown as WorkerScope

scope.onmessage = (e) => {
  void handle(e.data)
}

async function handle(req: HighlightRequest): Promise<void> {
  let hl: HighlighterCore
  try {
    hl = await getHighlighter()
  } catch {
    scope.postMessage({ id: req.id, ok: false, stage: 'load' })
    return
  }
  try {
    scope.postMessage({ id: req.id, ok: true, html: await highlightWith(hl, req.lang, req.code) })
  } catch {
    scope.postMessage({ id: req.id, ok: false, stage: 'highlight' })
  }
}
