// 趋势图（ADR-68）：数据里的空缺画成断开、没有数据时说「还没有采样」、键盘能读出每个点、带文字摘要和数据表。
import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { LineChart, nearestIndex, niceMax, splitRuns, type ChartPoint } from './LineChart'

const STEP = 5 * 60_000
const T0 = 1_800_000_000_000

describe('splitRuns', () => {
  it('keeps contiguous buckets together and breaks where buckets are missing', () => {
    const pts = [0, 1, 2, 5, 6, 9].map((i) => ({ ts: T0 + i * STEP }))
    expect(splitRuns(pts, STEP).map((r) => r.map((p) => (p.ts - T0) / STEP))).toEqual([[0, 1, 2], [5, 6], [9]])
  })
  it('a slightly late bucket is not a gap (up to 1.5 steps)', () => {
    expect(splitRuns([{ ts: 0 }, { ts: STEP * 1.4 }], STEP)).toHaveLength(1)
    expect(splitRuns([{ ts: 0 }, { ts: STEP * 1.6 }], STEP)).toHaveLength(2)
  })
  it('no points, no runs', () => {
    expect(splitRuns([], STEP)).toEqual([])
  })
})

describe('niceMax / nearestIndex', () => {
  it('rounds the axis up to 1, 2 or 5 × 10ⁿ', () => {
    expect([0, 1, 3, 7, 12, 99, 101, 4500].map(niceMax)).toEqual([1, 1, 5, 10, 20, 100, 200, 5000])
  })
  it('picks the closest point', () => {
    expect(nearestIndex([{ ts: 0 }, { ts: 10 }, { ts: 20 }], 14)).toBe(1)
    expect(nearestIndex([], 14)).toBe(-1)
  })
})

function mount(points: ChartPoint[]) {
  return render(
    <LineChart
      title="Online"
      testId="c"
      series={[
        { key: 'a', label: 'Accounts' },
        { key: 'd', label: 'Devices' },
      ]}
      points={points}
      stepMs={STEP}
      domain={[T0, T0 + 12 * STEP]}
      formatTick={(ts) => `tick${(ts - T0) / STEP}`}
      formatTime={(ts) => `t${(ts - T0) / STEP}`}
    />,
  )
}

describe('LineChart', () => {
  it('empty: says there are no samples yet and draws nothing', () => {
    const { container } = mount([])
    expect(screen.getByTestId('c')).toHaveAttribute('data-empty', 'true')
    expect(screen.getByText('No samples yet.')).toBeInTheDocument()
    expect(container.querySelector('svg')).toBeNull()
  })

  it('a gap in the data is drawn as separate runs for every series', () => {
    const { container } = mount([0, 1, 2, 6, 7].map((i) => ({ ts: T0 + i * STEP, values: [i, i * 2] })))
    expect(container.querySelectorAll('g[data-series="a"]')).toHaveLength(2)
    expect(container.querySelectorAll('g[data-series="d"]')).toHaveLength(2)
    // 一段里的路径只连自己的点：第一段 3 个点（M + 2 个 L）
    const first = container.querySelector('g[data-series="a"][data-run="0"] path[fill="none"]')!
    expect(first.getAttribute('d')!.match(/L/g)).toHaveLength(2)
  })

  it('has an accessible name, a text summary, a legend and a data table', () => {
    mount([0, 1].map((i) => ({ ts: T0 + i * STEP, values: [3 + i, 10] })))
    const plot = screen.getByRole('group', { name: 'Online' })
    expect(plot).toHaveAccessibleDescription(/2 samples from t0 to t1\. Latest: Accounts 4, Devices 10\. Highest: Accounts 4, Devices 10\./)
    expect(screen.getByTestId('c-legend')).toHaveTextContent('AccountsDevices')
    const toggle = screen.getByRole('button', { name: 'Show as a table' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    fireEvent.click(toggle)
    const table = screen.getByRole('table')
    expect(within(table).getAllByRole('row')).toHaveLength(3)
  })

  it('focus shows the latest point; arrow keys move; the readout has time and every value', () => {
    mount([0, 1, 2].map((i) => ({ ts: T0 + i * STEP, values: [i, 10 + i] })))
    const plot = screen.getByTestId('c-plot')
    fireEvent.focus(plot)
    expect(screen.getByTestId('c-tooltip')).toHaveTextContent('t22Accounts12Devices')
    fireEvent.keyDown(plot, { key: 'ArrowLeft' })
    expect(screen.getByTestId('c-tooltip')).toHaveTextContent('t11Accounts11Devices')
    fireEvent.keyDown(plot, { key: 'Home' })
    expect(screen.getByTestId('c-tooltip')).toHaveTextContent(/^t0/)
    fireEvent.blur(plot)
    expect(screen.queryByTestId('c-tooltip')).toBeNull()
  })
})
