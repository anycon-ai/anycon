// 连接图：你的电脑 — hub — 这个浏览器（spec/web.md § 4.2.1，DESIGN.md「进度图和讲解动画」）。
// 一张内联 SVG，不用动画库：每个部件按 `partsOf(view)` 出现或消失，出现时播一次 CSS 入场动画（index.css 的 `.cd-*`），
// 留在图上时不重播。图本身对读屏隐藏，意思由旁边的文字说清楚（配对表单的进度列表、讲解对话框的字幕）。
import type { CSSProperties, ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import { delayOf, partsOf, type DiagramView, type Part } from './diagram'

// 两条出站连接都从端点画向 hub：daemon 和浏览器都是自己连出去的，hub 不连进来
const LINK_A = 'M56 70 C56 40 120 34 154 34'
const LINK_B = 'M304 58 C304 40 240 34 206 34'
// 整条路线：电脑 → hub → 浏览器。hub 的方框画在它上面，通道和里面的数据包从 hub 后面穿过
const ROUTE = `${LINK_A} L206 34 C240 34 304 40 304 58`
// 短码由人从电脑抄到浏览器：从下面绕开 hub
const CODE_ARC = 'M88 107 Q190 146 290 116'

export function ConnectionDiagram({ view, className }: { view: DiagramView; className?: string }) {
  const { t } = useTranslation()
  const parts = partsOf(view)
  const show = (p: Part, node: (style: CSSProperties) => ReactNode): ReactNode => {
    if (!parts.has(p)) return null
    const delay = delayOf(view, p)
    return node(delay ? { animationDelay: `${delay}ms` } : {})
  }
  const tunnelDelay = delayOf(view, 'tunnel')

  return (
    <figure className={cn('select-none', className)} data-testid="connection-diagram" data-view={view}>
      <svg viewBox="0 0 360 132" className="h-auto w-full overflow-visible" aria-hidden="true" focusable="false" fill="none" strokeLinecap="round" strokeLinejoin="round">
        {/* ---- 线：在三个设备下面 ---- */}
        {show('preview', (s) => <path key="preview" d={ROUTE} className="cd-fade stroke-accent-text/60" strokeWidth={1.5} strokeDasharray="3 5" style={s} />)}
        {show('error', (s) => <path key="error" d={ROUTE} className="cd-fade stroke-danger" strokeWidth={1.5} strokeDasharray="3 5" style={s} />)}
        {show('codeArc', (s) => <path key="codeArc" d={CODE_ARC} pathLength={1} className="cd-draw stroke-fg-subtle" strokeWidth={1.25} style={s} />)}
        {show('linkA', (s) => <path key="linkA" d={LINK_A} pathLength={1} className="cd-draw stroke-fg-subtle" strokeWidth={1.5} style={s} />)}
        {show('linkB', (s) => <path key="linkB" d={LINK_B} pathLength={1} className="cd-draw stroke-fg-subtle" strokeWidth={1.5} style={s} />)}
        {show('tunnel', (s) => (
          <g key="tunnel">
            <path d={ROUTE} pathLength={1} className="cd-draw stroke-accent/20" strokeWidth={8} style={s} />
            <path d={ROUTE} pathLength={1} className="cd-draw stroke-accent" strokeWidth={2} style={s} />
          </g>
        ))}
        {show('pulseA', (s) => <path key="pulseA" d={LINK_A} pathLength={1} className="cd-travel stroke-accent-text" strokeWidth={4} style={s} />)}
        {show('pulseB', (s) => <path key="pulseB" d={LINK_B} pathLength={1} className="cd-travel stroke-accent-text" strokeWidth={4} style={s} />)}
        {show('handshake', (s) => <path key="handshake" d={ROUTE} pathLength={1} className="cd-travel cd-handshake stroke-accent-text" strokeWidth={4} style={s} />)}
        {show('packets', () => (
          <g key="packets">
            {[0, 350, 700].map((d) => (
              <path key={d} d={ROUTE} pathLength={1} className="cd-travel cd-packet stroke-accent-text" strokeWidth={4} style={{ animationDelay: `${d}ms` }} />
            ))}
          </g>
        ))}

        {/* ---- 你的电脑：一台 Mac mini 那样的扁盒子 ---- */}
        <rect x={22} y={70} width={68} height={22} rx={7} className="fill-surface stroke-fg-muted" strokeWidth={1.5} />
        <path d="M30 96 h52" className="stroke-border-strong" strokeWidth={1.5} />
        <circle cx={80} cy={81} r={1.8} className={parts.has('led') ? 'cd-fade fill-success' : 'fill-border-strong'} />

        {/* ---- hub ---- */}
        <rect x={154} y={20} width={52} height={28} rx={6} className="fill-surface stroke-fg-muted" strokeWidth={1.5} />
        <path d="M164 30 h32 M164 38 h32" className="stroke-border-strong" strokeWidth={1.5} />
        {show('hubHit', (s) => <rect key="hubHit" x={151} y={17} width={58} height={34} rx={8} className="cd-flash stroke-accent-text" strokeWidth={2} style={s} />)}
        {show('meta', (s) => (
          <g key="meta" className="cd-fade" style={s}>
            <rect x={163} y={56} width={34} height={11} rx={5.5} className="fill-bg-muted stroke-border-strong" strokeWidth={1} />
            <path d="M170 61.5 h4 M178 61.5 h4 M186 61.5 h4" className="stroke-fg-subtle" strokeWidth={1.5} />
          </g>
        ))}

        {/* ---- 这个浏览器 ---- */}
        <rect x={262} y={58} width={84} height={58} rx={6} className="fill-surface stroke-fg-muted" strokeWidth={1.5} />
        <path d="M262 68 h84" className="stroke-border-strong" strokeWidth={1.25} />
        <circle cx={269} cy={63} r={1.3} className="fill-border-strong" />
        <circle cx={274} cy={63} r={1.3} className="fill-border-strong" />
        <circle cx={279} cy={63} r={1.3} className="fill-border-strong" />

        {/* ---- 短码 ---- */}
        {show('code', (s) => (
          <g key="code" className="cd-pop" style={s}>
            <CodeChip x={26} y={100} />
          </g>
        ))}
        {show('codeIn', (s) => (
          <g key="codeIn" className="cd-pop" style={s}>
            <CodeChip x={274} y={84} />
          </g>
        ))}

        {/* ---- 两边各自派生出的密钥：只留在本地 ---- */}
        {show('keyA', (s) => (
          <g key="keyA" className="cd-pop" style={s}>
            <Key x={97} y={81} />
          </g>
        ))}
        {show('keyB', (s) => (
          <g key="keyB" className="cd-pop" style={s}>
            <Key x={258} y={100} mirror />
          </g>
        ))}

        {/* ---- 通道上的锁：内容只在两端解开 ---- */}
        {show('tunnel', () => (
          <g key="locks" className="cd-fade" style={{ animationDelay: `${tunnelDelay + 450}ms` }}>
            <Lock x={92} y={41} />
            <Lock x={268} y={41} />
          </g>
        ))}

        {/* ---- 浏览器里的结果：一张等你批准的卡片 ---- */}
        {show('card', (s) => (
          <g key="card" className="cd-pop" style={s}>
            <rect x={272} y={76} width={64} height={30} rx={4} className="fill-bg-subtle stroke-border-strong" strokeWidth={1} />
            <path d="M279 84 h36 M279 90 h22" className="stroke-fg-subtle" strokeWidth={1.5} />
            <rect x={304} y={95} width={26} height={7} rx={3.5} className="fill-accent" />
          </g>
        ))}

        {/* ---- 浏览器校验了 pair.ack ---- */}
        {show('confirm', (s) => (
          <g key="confirm" className="cd-pop" style={s}>
            <circle cx={346} cy={58} r={7} className="fill-success" />
            <path d="M342.6 58.2 l2.4 2.4 l4.4 -4.8" pathLength={1} className="cd-draw stroke-white" strokeWidth={1.6} style={{ animationDelay: '150ms' }} />
          </g>
        ))}
      </svg>
      <figcaption className="mt-1 grid grid-cols-3 text-center text-xs text-fg-muted">
        <span>{t('onboarding.diagram.machine')}</span>
        <span>{t('onboarding.diagram.hub')}</span>
        <span>{t('onboarding.diagram.browser')}</span>
      </figcaption>
    </figure>
  )
}

function CodeChip({ x, y }: { x: number; y: number }) {
  return (
    <>
      <rect x={x} y={y} width={60} height={14} rx={3} className="fill-bg-muted stroke-fg-subtle" strokeWidth={1} />
      <path d={`M${x + 7} ${y + 7} h9 M${x + 19} ${y + 7} h9 M${x + 32} ${y + 7} h9 M${x + 44} ${y + 7} h9`} className="stroke-fg-muted" strokeWidth={1.5} />
    </>
  )
}

function Key({ x, y, mirror = false }: { x: number; y: number; mirror?: boolean }) {
  return (
    <g transform={`translate(${x} ${y})${mirror ? ' scale(-1 1)' : ''}`}>
      <circle cx={4} cy={0} r={3.2} className="stroke-warning" strokeWidth={1.5} />
      <path d="M7.2 0 h9 M13.5 0 v3 M16 0 v2.4" className="stroke-warning" strokeWidth={1.5} />
    </g>
  )
}

function Lock({ x, y }: { x: number; y: number }) {
  return (
    <g transform={`translate(${x - 5} ${y - 5})`}>
      <rect x={0} y={4} width={10} height={8} rx={1.5} className="fill-surface stroke-accent-text" strokeWidth={1.25} />
      <path d="M2.5 4 v-1.5 a2.5 2.5 0 0 1 5 0 v1.5" className="stroke-accent-text" strokeWidth={1.25} />
    </g>
  )
}
