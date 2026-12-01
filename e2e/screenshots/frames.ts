/**
 * 把原始截图排成 README 用的合成图的 HTML：首图（桌面窗口 + 手机）、三联手机图、终端窗口。
 * 这里只产出 HTML 字符串，由 capture.ts 用同一个 Chromium 打开再截图。图片用 `file://` 地址引用。
 */

const FONT = `ui-sans-serif, system-ui, -apple-system, 'Segoe UI', 'PingFang SC', sans-serif`
const MONO = `ui-monospace, 'SF Mono', Menlo, Consolas, 'PingFang SC', monospace`

const BASE_CSS = `
  * { box-sizing: border-box; }
  html, body { margin: 0; }
  body {
    font-family: ${FONT};
    background:
      radial-gradient(60% 70% at 18% 0%, rgb(56 132 255 / 22%), transparent 70%),
      radial-gradient(50% 60% at 100% 100%, rgb(124 92 255 / 20%), transparent 70%),
      #0b0d10;
    overflow: hidden;
  }
  .window {
    position: absolute;
    border-radius: 12px;
    overflow: hidden;
    background: #121314;
    border: 1px solid rgb(255 255 255 / 12%);
    box-shadow: 0 30px 80px rgb(0 0 0 / 55%), 0 2px 10px rgb(0 0 0 / 40%);
  }
  .bar {
    height: 34px;
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 0 13px;
    background: #1b1d20;
    border-bottom: 1px solid rgb(255 255 255 / 8%);
  }
  .bar i { width: 11px; height: 11px; border-radius: 50%; background: #3a3d42; }
  .bar span {
    margin: 0 auto;
    padding: 3px 44px;
    border-radius: 6px;
    background: #121314;
    color: #8b9099;
    font-size: 12px;
    transform: translateX(-28px);
  }
  .window img { display: block; width: 100%; }
  .phone {
    position: absolute;
    padding: 9px;
    border-radius: 40px;
    background: #050506;
    border: 1px solid rgb(255 255 255 / 16%);
    box-shadow: 0 30px 70px rgb(0 0 0 / 65%), 0 2px 10px rgb(0 0 0 / 45%);
  }
  .phone img { display: block; width: 100%; border-radius: 31px; }
`

function page(width: number, height: number, body: string, extraCss = ''): string {
  return `<!doctype html><html><head><meta charset="utf-8"><style>${BASE_CSS}
  body { width: ${width}px; height: ${height}px; position: relative; }${extraCss}</style></head><body>${body}</body></html>`
}

const escapeHtml = (text: string): string =>
  text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')

export interface Composition {
  html: string
  width: number
  /** 省略 = 按内容的实际高度截（终端图的行数事先不知道，还会折行）。 */
  height?: number
}

/** 首图里手机屏幕那张图的元素 id：录制的动图逐帧换它的 `src`。 */
export const PHONE_SCREEN_ID = 'phone-screen'

/**
 * 首图：手机是主角，在前面、占满画面的高度；桌面窗口在它后面，只露出左边一大半、压暗一点。
 * 要讲的事是「一部手机就够用」。画面故意不宽：README 的栏宽只有八百多像素，画面越宽，手机里的字缩得越小。
 */
export function heroPage(desktop: string, phone: string, address: string): Composition {
  const width = 1200
  const height = 900
  const body = `
    <div class="window" style="left:40px; top:104px; width:1040px; opacity:0.8;">
      <div class="bar"><i></i><i></i><i></i><span>${escapeHtml(address)}</span></div>
      <img src="file://${desktop}">
    </div>
    <div class="phone" style="right:56px; top:30px; width:400px; padding:11px; border-radius:52px;">
      <img id="${PHONE_SCREEN_ID}" src="file://${phone}" style="border-radius:41px;">
    </div>`
  return { html: page(width, height, body), width, height }
}

/** 三台手机并排。 */
export function phonesPage(shots: string[]): Composition {
  const width = 1180
  const each = 316
  const top = 44
  // 手机截图是 390×844，外壳四边各 9px
  const height = Math.round(((each - 18) * 844) / 390 + 18 + top * 2)
  const gap = (width - each * shots.length) / (shots.length + 1)
  const body = shots
    .map(
      (shot, i) =>
        `<div class="phone" style="left:${gap + i * (each + gap)}px; top:${top}px; width:${each}px;"><img src="file://${shot}"></div>`,
    )
    .join('')
  return { html: page(width, height, body), width, height }
}

/** 终端窗口：第一行是命令，后面是它真实的输出。 */
export function terminalPage(command: string, output: string, title: string): Composition {
  const width = 1180
  const css = `
    body { height: auto; padding: 36px 40px; }
    .window { position: static; }
    pre {
      margin: 0;
      padding: 18px 22px 24px;
      color: #d7dae0;
      font: 14.5px/23px ${MONO};
      white-space: pre-wrap;
      word-break: break-word;
    }
    pre b { color: #7ee787; font-weight: 600; }
    pre u { color: #79c0ff; text-decoration: none; }
    pre s { color: #8b9099; text-decoration: none; }`
  const rendered = output
    .replace(/\s+$/, '')
    .split('\n')
    // 回显的提示词和工具调用这类以符号开头的行调暗，其余是 agent 的正文
    .map((line) => (/^\s*[>▸›]/.test(line) ? `<s>${escapeHtml(line)}</s>` : escapeHtml(line)))
    .join('\n')
  const body = `
    <div class="window">
      <div class="bar"><i></i><i></i><i></i><span>${escapeHtml(title)}</span></div>
      <pre><b>$</b> <u>${escapeHtml(command)}</u>\n${rendered}</pre>
    </div>`
  return { html: page(width, 0, body, css), width }
}
