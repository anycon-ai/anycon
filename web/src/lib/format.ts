import i18next from 'i18next'

/** 调用方没给语言时用界面当前的语言（i18next 还没初始化时按英文）。 */
const uiLanguage = (): string => i18next.resolvedLanguage ?? 'en'

/**
 * 按语言缓存 `Intl` 的格式化器：构造一个要解析语言和选项，列表里每一行都会调，不能每次新建。
 * 语言只有几种，缓存在页面的整个生命周期里复用。
 */
function perLanguage<T>(make: (lang: string) => T): (lang: string) => T {
  const byLang = new Map<string, T>()
  return (lang) => {
    let f = byLang.get(lang)
    if (f === undefined) {
      f = make(lang)
      byLang.set(lang, f)
    }
    return f
  }
}

const isZh = (lang: string): boolean => lang.toLowerCase().startsWith('zh')
// 紧凑写法里的日期：中文「12/3」「2025/12/3」，其它语言「Dec 3」「Dec 3, 2025」
const shortDateFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang, isZh(lang) ? { month: 'numeric', day: 'numeric' } : { month: 'short', day: 'numeric' }))
const shortYearDateFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang, isZh(lang) ? { year: 'numeric', month: 'numeric', day: 'numeric' } : { year: 'numeric', month: 'short', day: 'numeric' }))
const relativeFormat = perLanguage((lang) => new Intl.RelativeTimeFormat(lang, { numeric: 'auto', style: 'short' }))
const dateFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang))
const dayFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang, { year: 'numeric', month: 'long', day: 'numeric', weekday: 'short' }))
const timeFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang, { timeStyle: 'short' }))
const dateTimeFormat = perLanguage((lang) => new Intl.DateTimeFormat(lang, { dateStyle: 'medium', timeStyle: 'short' }))
const costFormat = perLanguage((lang) => new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD', currencyDisplay: 'narrowSymbol', minimumFractionDigits: 2, maximumFractionDigits: 2 }))
const zeroCostFormat = perLanguage((lang) => new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD', currencyDisplay: 'narrowSymbol', minimumFractionDigits: 0, maximumFractionDigits: 0 }))

/**
 * token 数：1_234 → "1.2k"，14_230 → "14k"，2_500_000 → "2.5M"。
 * 不跟界面语言走（不用 `Intl` 的 compact）：中英文界面里 token 数都习惯写 k / M，agent 自己的输出也这么写（如 `120k tokens`）；
 * 中文的 compact 会把 200k 写成「20万」，和同一屏上 agent 输出里的数字对不上。
 */
export function compactNumber(n: number): string {
  if (n < 1000) return String(n)
  const k = (n / 1000).toFixed(n < 10_000 ? 1 : 0).replace(/\.0$/, '')
  // 999_999 四舍五入成「1000k」时进到 M
  if (Number(k) < 1000) return `${k}k`
  return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
}

/** 12_300 → "12s"，72_000 → "1m 12s" */
export function formatDuration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000))
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ${s % 60}s`
  return `${Math.floor(m / 60)}h ${m % 60}m`
}

/**
 * 美元金额，千分位按界面语言写；符号一律是 `$`（`narrowSymbol`：中文默认会写成 `US$`，界面里只有美元，不用区分）。
 * 0 写成 `$0`，不到一分写成 `<$0.01`，其余都是两位小数。
 */
export function formatCost(usd: number, lang: string = uiLanguage()): string {
  if (usd === 0) return zeroCostFormat(lang).format(0)
  const f = costFormat(lang)
  return usd < 0.01 ? `<${f.format(0.01)}` : f.format(usd)
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`
  const units = ['KiB', 'MiB', 'GiB', 'TiB']
  let v = n / 1024
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`
}

/** 和现在差不到这么多时，相对时间写「现在」。 */
export const RELATIVE_NOW_MS = 45_000

export function formatRelative(ts: number, lang: string, now: number = Date.now()): string {
  const diff = ts - now
  const abs = Math.abs(diff)
  const rtf = relativeFormat(lang)
  if (abs < RELATIVE_NOW_MS) return rtf.format(0, 'second')
  if (abs < 3_600_000) return rtf.format(Math.round(diff / 60_000), 'minute')
  if (abs < 86_400_000) return rtf.format(Math.round(diff / 3_600_000), 'hour')
  if (abs < 30 * 86_400_000) return rtf.format(Math.round(diff / 86_400_000), 'day')
  return formatDate(ts, dateFormat(lang))
}

/**
 * 列表行尾用的紧凑相对时间：「刚刚」「5 分」「3 时」「昨天」「4 天」「12/3」（英文 `now` / `5m` / `3h` / `1d` / `4d` / `Dec 3`），
 * 不是今年的带上年份。按经过的时间算：不到 1 分钟、1 小时、24 小时、48 小时（昨天）、7 天，再往前写日期。
 * 时间在将来（时钟有偏差）时当作「刚刚」。完整的日期时间放在悬停提示里（`formatDateTime`）。
 */
export function formatRelativeCompact(ts: number, lang: string, now: number = Date.now()): string {
  const t = i18next.getFixedT(lang)
  const ago = Math.max(0, now - ts)
  if (ago < 60_000) return t('relativeCompact.now')
  if (ago < 3_600_000) return t('relativeCompact.minutes', { count: Math.floor(ago / 60_000) })
  if (ago < 86_400_000) return t('relativeCompact.hours', { count: Math.floor(ago / 3_600_000) })
  if (ago < 2 * 86_400_000) return t('relativeCompact.yesterday')
  if (ago < 7 * 86_400_000) return t('relativeCompact.days', { count: Math.floor(ago / 86_400_000) })
  const sameYear = new Date(ts).getFullYear() === new Date(now).getFullYear()
  return formatDate(ts, sameYear ? shortDateFormat(lang) : shortYearDateFormat(lang))
}

export function formatDateTime(ts: number, lang: string): string {
  return formatDate(ts, dateTimeFormat(lang))
}

/**
 * 窄行里写一个时刻（多半在将来，如自动恢复）：今天只写几点几分，别的日子前面加短日期，不是今年的日期带上年份。
 * 按本地日历日算。完整的日期时间放在悬停提示里（`formatDateTime`）。
 */
export function formatShortDateTime(ts: number, lang: string, now: number = Date.now()): string {
  const d = new Date(ts)
  const today = new Date(now)
  if (d.toDateString() === today.toDateString()) return formatTime(ts, lang)
  const date = formatDate(ts, d.getFullYear() === today.getFullYear() ? shortDateFormat(lang) : shortYearDateFormat(lang))
  return `${date} ${formatTime(ts, lang)}`
}

/** 分组标题用的日期：带星期，不带时间（例如「2026年12月14日周一」「Mon, December 14, 2026」）。 */
export function formatDay(ts: number, lang: string): string {
  return formatDate(ts, dayFormat(lang))
}

/** 只有几点几分（日期已经写在别处时用）。 */
export function formatTime(ts: number, lang: string): string {
  return formatDate(ts, timeFormat(lang))
}

/** 时间戳超出范围（`Invalid Date`）时和 `toLocaleString` 一样返回 "Invalid Date"：`Intl.DateTimeFormat#format` 会抛错。 */
function formatDate(ts: number, f: Intl.DateTimeFormat): string {
  const d = new Date(ts)
  return Number.isNaN(d.getTime()) ? String(d) : f.format(d)
}
