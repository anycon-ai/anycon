/**
 * 把原始截图排成 README 用的合成图的 HTML：首图（桌面窗口 + 手机）、三联手机图、终端窗口；
 * 另有一张不用截图的隐私模型图。
 * 这里只产出 HTML 字符串，由 capture.ts 用同一个 Chromium 打开再截图。图片用 `file://` 地址引用。
 */
import type { PrivacyDiagram } from './content.js'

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
 *
 * 背景是一张桌面壁纸（`wallpaper`，浏览器能解码的图，居中铺满）：窗口和手机外壳都是近黑色，放在近黑的底上
 * 轮廓看不出来，放在一张照片上就像真的桌面。窗口和手机盖住了画面的大半，壁纸只在四周露出一圈，
 * 所以要挑四边都不太暗的照片。默认用与横幅呼应的蓝紫色渐变。
 * 窗口不透明，压暗靠盖在里面的一层半透明深色，不用 `opacity`：否则亮的背景会透进截图，字发灰。
 * 手机左边压在窗口上，那一段只能靠外壳自己的亮边框和窗口分开。
 * 两张截图的左上角都落在整数的设备像素上（动图是 1.5 倍），不会因为摆在半个像素上再糊一层。
 */
export function heroPage(
  desktop: string,
  phone: string,
  address: string,
  wallpaper?: string,
): Composition {
  const width = 1200
  const height = 900
  const backdrop = wallpaper
    ? `body { background: #0b0d10 url("${encodeURI(`file://${wallpaper}`)}") center / cover no-repeat; }`
    : `body { background:
        radial-gradient(ellipse 78% 98% at 0% 0%, #d8e8ff, transparent 84%),
        radial-gradient(ellipse 54% 95% at 100% 100%, #b6afff, transparent 88%),
        linear-gradient(142deg, #92baff 5%, #7887df 53%, #c7d8ff); }`
  const css = `
    ${backdrop}
    .window {
      border-color: rgb(255 255 255 / 22%);
      box-shadow: 0 30px 70px rgb(0 0 0 / 55%), 0 2px 10px rgb(0 0 0 / 40%);
    }
    .window::after {
      content: '';
      position: absolute;
      inset: 0;
      background: rgb(6 8 14 / 20%);
    }
    .phone {
      border: 2px solid transparent;
      background:
        linear-gradient(#050506, #050506) padding-box,
        linear-gradient(160deg, #8a93a8, #3a3f4c 30%, #262a33 60%, #6b7386) border-box;
      box-shadow: 0 0 0 1px rgb(0 0 0 / 55%), 0 30px 70px rgb(0 0 0 / 60%), 0 2px 10px rgb(0 0 0 / 45%);
    }`
  // 窗口 left/top 是奇数：加上 1px 边框和 34px 标题栏，截图的左上角在 (42, 140)，乘 1.5 是整数。
  // 手机外壳 2px 边框 + 10px 内边距，屏幕的左上角在 (756, 42)
  const body = `
    <div class="window" style="left:41px; top:105px; width:1040px;">
      <div class="bar"><i></i><i></i><i></i><span>${escapeHtml(address)}</span></div>
      <img src="file://${desktop}">
    </div>
    <div class="phone" style="right:56px; top:30px; width:400px; padding:10px; border-radius:52px;">
      <img id="${PHONE_SCREEN_ID}" src="file://${phone}" style="border-radius:41px;">
    </div>`
  return { html: page(width, height, body, css), width, height }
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

const icon = (paths: string): string =>
  `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${paths}</svg>`

const ICONS = {
  devices: icon(
    '<rect x="2" y="4" width="13" height="10" rx="1.5"/><path d="M1 17.5h11"/><rect x="16" y="8" width="6" height="12" rx="1.5"/>',
  ),
  hub: icon('<path d="M4 8h16M16 4l4 4-4 4"/><path d="M20 16H4M8 12l-4 4 4 4"/>'),
  machine: icon(
    '<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/>',
  ),
  lock: icon(
    '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  ),
  warning: icon('<path d="M12 4 2.5 20h19Z"/><path d="M12 10v4.5M12 17.5h.01"/>'),
}

/**
 * 隐私模型图：左边是你的设备，右边是你的机器，中间一条 Noise 管道穿过 hub。
 * hub 那张卡片只列它看得到的元数据；从 hub 指向 Web UI 的那条琥珀色箭头和底部的提醒是图的一部分，
 * 不能省：没有它们，这张图就成了「hub 什么都看不到」（ADR-32）。
 * 字不能小：README 的栏宽只有八百多像素，这里 18px 的字到那里是 12px 多一点。
 */
export function privacyPage(labels: PrivacyDiagram): Composition {
  const width = 1200
  const height = 560
  const css = `
    body { color: #e6e8ec; font-size: 18px; line-height: 26px; }
    .card {
      position: absolute;
      padding: 22px 24px;
      border-radius: 16px;
      background: #121314;
      border: 1px solid rgb(255 255 255 / 12%);
      box-shadow: 0 24px 60px rgb(0 0 0 / 45%);
    }
    h2 {
      display: flex;
      align-items: center;
      gap: 10px;
      margin: 0;
      font-size: 24px;
      line-height: 30px;
      font-weight: 650;
    }
    h2 svg { width: 26px; height: 26px; color: #7aa2ff; }
    h2 small { color: #8b9099; font: 500 16px ${MONO}; }
    .item {
      position: absolute;
      left: 20px;
      right: 20px;
      height: 82px;
      display: flex;
      flex-direction: column;
      justify-content: center;
      padding: 0 16px;
      border-radius: 10px;
      background: #1b1d20;
      border: 1px solid rgb(255 255 255 / 8%);
      color: #9aa0aa;
      text-wrap: balance;
    }
    .item b { display: block; color: #e6e8ec; font-size: 20px; font-weight: 600; }
    .item.plain { color: #c9cdd4; }
    .item.served { border-color: rgb(245 185 66 / 55%); color: #f5b942; }
    .hub p { margin: 10px 0 6px; color: #9aa0aa; }
    .hub ul { margin: 0; padding: 0; list-style: none; }
    .hub li { padding-left: 18px; position: relative; }
    .hub li::before {
      content: '';
      position: absolute;
      left: 2px;
      top: 11px;
      width: 5px;
      height: 5px;
      border-radius: 50%;
      background: #7aa2ff;
    }
    .tunnel {
      position: absolute;
      left: 350px;
      top: 124px;
      width: 500px;
      height: 42px;
      display: flex;
      align-items: center;
      justify-content: center;
      gap: 9px;
      border-radius: 21px;
      border: 1.5px solid transparent;
      background:
        linear-gradient(90deg, #14264f, #1c2260 50%, #2a2262) padding-box,
        linear-gradient(90deg, #43c7fa, #557fff 50%, #9c8aff) border-box;
      box-shadow: 0 0 28px rgb(85 127 255 / 35%);
      font-weight: 600;
      color: #dfe6ff;
    }
    .tunnel svg { width: 20px; height: 20px; color: #8fd4ff; }
    .served-arrow { position: absolute; left: 350px; top: 291px; width: 70px; height: 24px; }
    .caveat {
      position: absolute;
      left: 40px;
      top: 410px;
      width: 1120px;
      height: 106px;
      display: flex;
      align-items: center;
      gap: 20px;
      padding: 0 28px;
      border-radius: 16px;
      background: rgb(245 185 66 / 8%);
      border: 1px solid rgb(245 185 66 / 45%);
    }
    .caveat svg { flex: none; width: 34px; height: 34px; color: #f5b942; }
    .caveat b { display: block; font-size: 20px; line-height: 30px; font-weight: 600; }
    .caveat span { color: #b3b8c0; }`
  const body = `
    <div class="card" style="left:40px; top:48px; width:310px; height:330px;">
      <h2>${ICONS.devices}${escapeHtml(labels.devices)}</h2>
      <div class="item" style="top:118px;"><b>CLI · SDK</b>${escapeHtml(labels.installedCode)}</div>
      <div class="item served" style="top:214px;"><b>Web UI</b>${escapeHtml(labels.servedCode)}</div>
    </div>
    <div class="card hub" style="left:420px; top:96px; width:360px; height:282px; padding:92px 28px 0;">
      <h2>${ICONS.hub}hub</h2>
      <p>${escapeHtml(labels.hubRole)}</p>
      <ul>${labels.metadata.map((line) => `<li>${escapeHtml(line)}</li>`).join('')}</ul>
    </div>
    <div class="card" style="left:850px; top:48px; width:310px; height:330px;">
      <h2>${ICONS.machine}${escapeHtml(labels.machine)} <small>daemon</small></h2>
      <div class="item plain" style="top:118px;">${escapeHtml(labels.history)}</div>
      <div class="item plain" style="top:214px;">${escapeHtml(labels.agents)}</div>
    </div>
    <div class="tunnel">${ICONS.lock}${escapeHtml(labels.tunnel)}</div>
    <svg class="served-arrow" viewBox="0 0 70 24" fill="none" stroke="#f5b942" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M68 12H6" stroke-dasharray="5 6"/><path d="M13 5 5 12l8 7"/>
    </svg>
    <div class="caveat">
      ${ICONS.warning}
      <div><b>${escapeHtml(labels.caveat)}</b><span>${escapeHtml(labels.advice)}</span></div>
    </div>`
  return { html: page(width, height, body, css), width, height }
}
