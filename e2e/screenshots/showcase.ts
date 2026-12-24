/**
 * README 营销配图复用官网演示的界面。固定在指定的演示时刻，不启动 daemon 或调用 agent。
 * bun e2e/screenshots/showcase.ts
 */
import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { chromium, type Page } from '@playwright/test'

import type { Lang } from './content.js'

const root = fileURLToPath(new URL('../../', import.meta.url))
const logo =
  'data:image/svg+xml;base64,' + readFileSync(join(root, 'web/public/logo.svg')).toString('base64')

function hardware(name: string) {
  return (
    'data:image/webp;base64,' +
    readFileSync(new URL(`./${name}.webp`, import.meta.url)).toString('base64')
  )
}

// 官网的演示用 data-win 标注每个元素的显示时段（秒），同一个元素可以有多段。
async function screen(page: Page, scene: string, time: number, dark = false) {
  const panel = page.locator('#demo-panel-' + scene)
  await panel.evaluate(
    (current, frame) => {
      document.querySelector('.demo-viewport')!.classList.toggle('ui-dark', frame.dark)
      for (const el of document.querySelectorAll<HTMLElement>('[data-scene]')) {
        el.hidden = el !== current
      }
      for (const el of current.querySelectorAll<HTMLElement>('[data-win]')) {
        el.hidden = !el.dataset.win!.split(' ').some((range) => {
          const [start, end] = range.split(':')
          return frame.time >= Number(start) && frame.time < Number(end || Infinity)
        })
      }
    },
    { time, dark },
  )
  const app = panel.locator('.app').last()
  const size = await app.boundingBox()
  if (!size || size.height < 600 || !(await app.innerText()).trim()) {
    throw new Error(`No visible demo for ${scene} at ${time}s`)
  }
  const png = await app.screenshot({ timeout: 5000 })
  return 'data:image/png;base64,' + png.toString('base64')
}

async function screens(page: Page, lang: Lang) {
  await page.route('**/*', (route) => {
    const request = route.request()
    return ['document', 'stylesheet', 'font', 'image'].includes(request.resourceType())
      ? route.continue()
      : route.abort()
  })
  const site = process.env.SHOTS_SITE ?? 'https://anycon.ai'
  await page.goto(new URL(lang === 'zh' ? '/zh/' : '/', site).href)
  await page.evaluate(() => document.fonts.ready)
  // 去掉演示舞台上的缩放和设备边框，保留完整的屏幕内容。
  await page.addStyleTag({
    content: `
    .demo-canvas { transform:none !important }
    .demo .app { border:none !important; box-shadow:none !important; border-radius:0 !important }
    .demo .app::after, .demo [data-cursor] { display:none !important }
    .demo .app-statusbar { padding-top:10px }
    .demo .app-statusbar .app-island { background:#07080c }
    .demo * { animation:none !important; transition:none !important }
    .demo .app-titlebar .app-lights i:first-child { background:#fc695e }
    .demo .app-titlebar .app-lights i:nth-child(2) { background:#fac050 }
    .demo .app-titlebar .app-lights i:last-child { background:#51c75c }
  `,
  })
  await page.setViewportSize({ width: 1350, height: 960 })
  const desktop = await screen(page, 'flow', 19.5)
  const project = await screen(page, 'changes', 4, true)
  await page.setViewportSize({ width: 410, height: 960 })
  return {
    desktop,
    project,
    twin: await screen(page, 'twin', 4.8),
    inbox: await screen(page, 'twin', 20),
    approval: await screen(page, 'approvals', 5.15),
    changes: await screen(page, 'changes', 4),
  }
}

const css = `
  * { box-sizing:border-box }
  body {
    margin:0; position:relative; overflow:hidden; height:100vh;
    font-family:system-ui,-apple-system,"PingFang SC",sans-serif;
    background:
      radial-gradient(ellipse 65% 98% at 6% -8%,#dce8ff,transparent 83%),
      radial-gradient(ellipse 57% 82% at 91% 106%,#dad6ff,transparent 82%),
      radial-gradient(ellipse 40% 74% at 77% 45%,#dae6ff,transparent 96%),#f5f7ff;
    color:#101629; border-radius:32px;
    box-shadow:inset 0 0 0 1px #223b7c13;
  }
  .copy { position:absolute; left:70px; top:124px }
  header { display:flex; align-items:center; gap:11px; font-size:36px; font-weight:650; letter-spacing:-1.5px }
  header img { width:62px; margin-left:-5px }
  h1 { font-size:48px; line-height:1.16; letter-spacing:-1.7px; margin:33px 0 22px; font-weight:730 }
  b { color:#455aeb; font-weight:inherit }
  p { font-size:20px; letter-spacing:-.25px; line-height:1.52; color:#49556c; margin:0 }
  footer { display:flex; align-items:center; gap:15px; font-size:16px; color:#56627a; margin-top:49px }
  footer strong { font-weight:630; color:#293449 }
  footer i { width:1px; background:#b8c2da; height:15px }
  :lang(zh) h1 { font-size:51px; letter-spacing:-1.6px; line-height:1.22; font-weight:700 }
  :lang(zh) p { letter-spacing:.1px }
  .device {
    position:absolute; padding:2px; border-radius:var(--radius);
    background:linear-gradient(120deg,#abb1c2,#494d57 16%,#242834 37%,#848795 65%,#242530 90%,#b4b9ca);
    box-shadow:0 0 0 1px #0e1020,0 2px 3px #0f142640,0 9px 18px #18275022,0 28px 50px -10px #1627504d;
  }
  .glass { padding:var(--edge); background:#090a0e; border-radius:calc(var(--radius) - 2px) }
  .glass img { display:block; width:100%; border-radius:calc(var(--radius) - 2px - var(--edge)) }
  .phone { --radius:32px; --edge:5px; width:206px }
  .phone::before, .phone::after {
    position:absolute; content:""; height:8%; top:25%; left:-3px; width:2px;
    border-radius:1px 0 0 1px; background:linear-gradient(#22232d,#707482 5%,#33343e 94%,#16171c);
    box-shadow:0 40px #41434c
  }
  .phone::after { left:auto; right:-3px; top:29%; height:14%; box-shadow:none; transform:rotate(180deg) }
  .front { --radius:39px; --edge:7px; width:256px; left:530px; top:48px }
  .front .glass { background:#f6f7fa; border:var(--edge) solid #090a0e; padding:0 }
  .front .glass img { border-bottom-left-radius:0; border-bottom-right-radius:0 }
  .address { display:flex; align-items:center; justify-content:space-between; margin:6px 10px 0; padding:0 10px;
    height:30px; background:white; box-shadow:0 1px 5px #18275025; border-radius:12px; font-size:12px; font-weight:500 }
  .address svg { width:14px; height:14px; fill:none; stroke:currentColor; stroke-width:1.7; stroke-linecap:round; stroke-linejoin:round }
  .front .glass::after { content:''; display:block; width:82px; height:3px; margin:10px auto 5px; background:#111; border-radius:2px }
  .connections { position:absolute; left:780px; top:148px }
  .node { position:absolute; left:915px; width:302px; text-align:center; font-size:24px; font-weight:650; letter-spacing:-.6px }
  .node img { display:block; margin:0 auto 14px; filter:drop-shadow(0 15px 12px #20326530) }
  .node::after { content:''; display:inline-block; width:11px; height:11px; margin:0 0 3px 12px;
    background:#0cb57a; border-radius:50%; box-shadow:0 0 0 5px #0cb57a20 }
  .trio { display:flex; justify-content:center; align-items:center; gap:72px; height:100% }
  .trio .phone { position:relative; --radius:46px; --edge:8px; width:321px }
  .trio .phone::before { box-shadow:0 62px #41434c }
`

function device(src: string, classes: string, toolbar = '') {
  return `<div class="device ${classes}"><div class="glass"><img src="${src}">${toolbar}</div></div>`
}

function banner(approval: string, lang: Lang) {
  const zh = lang === 'zh'
  const address = `<div class="address">
    <svg viewBox="0 0 20 20"><rect x="2" y="3" width="16" height="8" rx="2"/><path d="M3 14h14M3 17h14"/></svg>
    hub.anycon.ai
    <svg viewBox="0 0 20 20"><path d="M10 4a7 7 0 1 0 7 7M7 1l3 3-3 3"/></svg>
  </div>`
  return `<div class="copy">
    <header><img src="${logo}">Anycon</header>
    <h1>${zh ? '远程控制<br><b>多个 Agent</b>' : 'Control multiple<br><b>agents remotely</b>'}</h1>
    <p>${zh ? '在多台电脑上运行 Claude Code 和 Codex。<br>用手机浏览器看改动、批命令，无需 VPN。' : 'Run Claude Code and Codex across machines.<br>Use your phone’s browser. No VPN required.'}</p>
    <footer><strong>anycon.ai</strong><i></i>${zh ? '开源 · 可自建' : 'Open source · Self-hostable'}</footer>
  </div>
  <svg class="connections" width="180" height="300" fill="none" stroke="#6076ee" stroke-width="3" stroke-linecap="round" stroke-dasharray="5 8">
    <path d="M0 118C86 118 76 8 166 8"/>
    <path d="M0 172C78 172 66 268 149 268"/>
  </svg>
  <div class="node" style="top:66px"><img width="242" src="${hardware('mac-mini')}">Mac mini</div>
  <div class="node" style="top:310px"><img width="292" src="${hardware('windows')}">Windows</div>
  ${device(approval, 'phone front', address)}`
}

// 流程示意与右侧官网的 CSV 示例对应。返工箭头只在实现和审查之间。
function flow(desktop: string, zh: boolean) {
  const steps = zh
    ? [
        ['你批准计划', '确定 CSV 导出格式'],
        ['Claude Code 实现', '编写导出代码和测试'],
        ['Codex 审查', '发现引号转义问题，退回修改'],
        ['你验收改动', '查看修复后的完整 diff'],
      ]
    : [
        ['You approve the plan', 'Set the CSV export requirements'],
        ['Claude Code builds', 'Write the exporter and tests'],
        ['Codex reviews', 'Flag unescaped quotes'],
        ['You review the diff', 'Check the fix and the final export'],
      ]
  const icons = [
    'M6 4H3v17h16V4h-3 M8 2h7v4H8z M7 13l3 3 5-6',
    'M7 6l-6 6 6 6 M17 6l6 6-6 6 M14 3l-4 18',
    'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6 M7 10l2 2 4-4',
    'M3 12a9 9 0 1 1 18 0 9 9 0 1 1-18 0 M8 12l3 3 5-6',
  ]
  return `<style>
    .flow { position:absolute; left:75px; top:62px; width:410px }
    .flow h2 { font-size:36px; line-height:44px; letter-spacing:-1.2px; margin:0 0 24px }
    .step { display:flex; gap:18px; align-items:center; position:relative; height:96px }
    .step:not(:last-child)::after { content:''; position:absolute; top:76px; height:40px; left:26px; width:2px; background:#b6c3ef }
    .step svg { flex:none; width:54px; height:54px; padding:13px; border-radius:50%; color:#fff; background:linear-gradient(145deg,#6689ff,#4739de); box-shadow:0 6px 15px #313e9a22 }
    .step:first-of-type svg,.step:last-of-type svg { color:#394ddd; background:#fff; border:1px solid #cbd6ff }
    .step:last-of-type svg { color:#098161; border-color:#abe8d5 }
    .step strong { font-size:24px; letter-spacing:-.5px }
    .step small { display:block; color:#526079; font-size:18px; margin-top:4px }
    .retry { position:absolute; left:27px; top:212px; overflow:visible }
    .run { position:absolute; right:44px; top:80px; width:748px; border:1px solid #b1bfd8; border-radius:19px; box-shadow:0 26px 50px -12px #22337242, 0 4px 16px #18275016 }
  </style>
  <div class="flow">
    <h2>${zh ? '导出订单为 CSV' : 'Export orders as CSV'}</h2>
    <svg class="retry" width="1" height="1" fill="none" stroke="#5865db" stroke-width="2.5">
      <path d="M-27 96h-12q-14 0-14-14V14q0-14 14-14h9" stroke-dasharray="5 4"/>
      <path d="M-37 -6l7 6-7 6" stroke-linecap="round" stroke-linejoin="round"/>
    </svg>
    ${steps
      .map(
        ([title, detail], i) => `<div class="step">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="${icons[i]}"/></svg>
      <div><strong>${title}</strong><small>${detail}</small></div></div>`,
      )
      .join('')}
  </div>
  <img class="run" src="${desktop}">`
}

// 远程检查的方向与镜像 agent 不同。项目节点发送检查点，检查节点只回传结果和输出末尾。
function machines(desktop: string, zh: boolean) {
  return `<style>
    .laptop { --radius:19px; --edge:9px; width:464px; top:73px; left:62px }
    .laptop::after { content:''; position:absolute; height:18px; bottom:-10px; left:-30px; right:-30px;
      background:radial-gradient(ellipse 60px 11px at 50% 0,#858d9f 70%,#0000 75%),linear-gradient(#f5f6fc 0%,#c7ccd9 34%,#9da4b7 54%,#677189 90%,#33394d);
      box-shadow:0 9px 10px #15183f30; border-radius:2px 2px 24px 24px / 2px 2px 14px 14px }
    .server { position:absolute; width:382px; left:839px; top:81px; filter:drop-shadow(0 19px 18px #14234b30) }
    .shell { margin:0 20px -8px; position:relative; z-index:1; background:#14192a; border-radius:16px;
      border:2px solid #37405a; box-shadow:0 8px 15px #0b133650; color:white; font:20px/1.6 Menlo,monospace; padding:0 24px 17px }
    .shell div { color:#c7cfe2; font-size:16px; padding:8px 0; margin-bottom:12px; border-bottom:1px solid #343d51 }
    .shell span { color:#71e7be }
    .rack { margin-top:7px; padding:0 19px; height:55px; border-radius:10px; display:flex; align-items:center; gap:10px;
      background:linear-gradient(#49546b,#222a3d 8%,#1a2238 88%,#0b1021);border:2px solid #111729 }
    .rack::before { content:''; flex:1; height:28px; background:radial-gradient(#080d19 2px,transparent 2.6px) 0 0/7px 7px; margin-right:22px }
    .rack i { width:8px; height:8px; border-radius:50%; background:#70f4c1; box-shadow:0 0 8px #44e5c488 }
    .rack i:last-child { background:#88aaff; box-shadow:0 0 8px #4477ff77 }
    .label { position:absolute; top:395px; width:446px; text-align:center; font-size:30px; font-weight:680; letter-spacing:-.7px }
    .label small { display:block; color:#515f79; font-size:20px; font-weight:450; letter-spacing:0; margin-top:6px }
    .transfer { position:absolute; left:554px; width:250px; text-align:center; top:132px; font-size:21px; font-weight:600; color:#3543c9 }
    .transfer svg { display:block; margin:13px auto; height:94px; width:220px }
  </style>
  ${device(desktop, 'laptop')}
  <div class="transfer">
    ${zh ? '发送检查点代码' : 'Send checkpoint'}
    <svg viewBox="0 0 220 94" fill="none" stroke="#4c5bea" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round">
      <path d="M3 11H216m-11 -9 11 9-11 9 M216 83H4m11 -9-11 9 11 9"/>
      <circle cx="63" cy="11" r="7" fill="#fff"/><circle cx="156" cy="83" r="7" fill="#fff"/>
    </svg>
    ${zh ? '返回测试结果' : 'Return test results'}
  </div>
  <div class="server">
    <div class="shell"><div>linux  /  tests</div>$ npm test<br><span>✓ Tests passed</span></div>
    <div class="rack"><i></i><i></i><i></i></div>
    <div class="rack"><i></i><i></i><i></i></div>
  </div>
  <div class="label" style="left:71px">Mac<small>${zh ? '在流程分支上修改代码' : 'Build on the flow branch'}</small></div>
  <div class="label" style="left:807px">Linux<small>${zh ? '在临时 worktree 运行测试' : 'Test in a temporary worktree'}</small></div>`
}

async function render(page: Page, lang: Lang, name: string, height: number, body: string) {
  await page.setViewportSize({ width: 1280, height })
  await page.setContent(
    `<!doctype html><html lang="${lang}"><style>${css}</style><body>${body}</body></html>`,
  )
  await page.evaluate(async () => {
    await Promise.all([...document.images].map((img) => img.decode()))
    await document.fonts.ready
    const copy = document.querySelector('.copy')?.getBoundingClientRect()
    const front = document.querySelector('.front')?.getBoundingClientRect()
    if (copy && front && front.left - copy.right < 32) throw new Error('Banner text too wide')
    for (const el of document.querySelectorAll(
      '.device, .node, .flow, .run, .label, .server, .transfer',
    )) {
      const rect = el.getBoundingClientRect()
      if (
        rect.bottom > innerHeight - 16 ||
        rect.top < 16 ||
        rect.left < 16 ||
        rect.right > innerWidth - 16
      ) {
        throw new Error(`Element outside the frame: ${el.className}`)
      }
    }
  })
  const png = await page.screenshot({ omitBackground: true })
  const directory = join(root, 'docs/assets/readme', lang)
  mkdirSync(directory, { recursive: true })
  execFileSync(
    'cwebp',
    ['-quiet', '-q', '93', '-sharp_yuv', '-o', join(directory, name + '.webp'), '--', '-'],
    { input: png, timeout: 30000 },
  )
}

const browser = await chromium.launch()
try {
  for (const lang of ['en', 'zh'] as const) {
    const source = await browser.newPage({ deviceScaleFactor: 2, colorScheme: 'light' })
    const shots = await screens(source, lang)
    await source.close()
    const page = await browser.newPage({ deviceScaleFactor: 2 })
    await render(page, lang, 'banner', 640, banner(shots.approval, lang))
    await render(page, lang, 'flow', 596, flow(shots.desktop, lang === 'zh'))
    await render(page, lang, 'machines', 530, machines(shots.project, lang === 'zh'))
    const phones = [shots.twin, shots.inbox, shots.changes]
      .map((src) => device(src, 'phone'))
      .join('')
    await render(page, lang, 'mobile', 800, `<div class="trio">${phones}</div>`)
    await page.close()
  }
} finally {
  await browser.close()
}
