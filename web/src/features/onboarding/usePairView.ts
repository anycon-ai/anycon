import { useEffect, useRef, useState } from 'react'
import type { PairPhase } from '@/features/pairing/usePairing'
import { useMediaQuery } from '@/lib/useMediaQuery'
import { DWELL, nextView, pairView, type PairView } from './diagram'

/** 系统要求减弱动效。 */
export function useReducedMotion(): boolean {
  return useMediaQuery('(prefers-reduced-motion: reduce)', false)
}

/**
 * 连接图上正在显示的配对画面：跟着 `usePairing` 的阶段走，但每一步至少停留 `DWELL` 毫秒，免得一闪而过。
 * 所以图可能比真实进度慢一点；调用方要等它走到 `done` 再离开页面。减弱动效时不追，直接显示真实阶段。
 */
export function usePairView(phase: PairPhase): PairView {
  const reduced = useReducedMotion()
  const target = pairView(phase)
  const [shown, setShown] = useState<PairView>(target)
  const since = useRef(Date.now())

  useEffect(() => {
    since.current = Date.now()
  }, [shown])

  useEffect(() => {
    if (reduced || shown === target) return
    // 失败和重新开始不用等动画
    const wait = target === 'idle' || target === 'error' ? 0 : Math.max(0, DWELL[shown] - (Date.now() - since.current))
    const id = setTimeout(() => setShown((s) => nextView(s, target)), wait)
    return () => clearTimeout(id)
  }, [shown, target, reduced])

  return reduced ? target : shown
}
