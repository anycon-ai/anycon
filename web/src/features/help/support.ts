// 「帮助与反馈」的渠道（ADR-67 第 6 条）：bug 和功能建议去 GitHub Issues；账号问题、申请额度、举报滥用写信给这个 hub 的运营者
// （`/api/config.support_email`）。信的主题和正文在浏览器里拼好，带上账号 id 和两边的版本号；hub 没有接收反馈的接口，什么都不经过它。
import type { TFunction } from 'i18next'
import type { ApiConfig } from '@/api/types'
import { isPlausibleEmail } from '@/lib/email'

/** 软件本身的问题入口，和用的是哪个 hub 无关，所以写死。 */
export const ISSUES_URL = 'https://github.com/anycon-ai/anycon/issues'

/** 写信的原因：决定信的主题。 */
export type SupportTopic = 'general' | 'quota' | 'suspended'

/** 附在信里、也在对话框里列出来的诊断信息。没有的项（没登录时的账号 id、配置还没拉到时的 hub 版本）不出现。 */
export interface SupportDetails {
  accountId?: string
  hubVersion?: string
  webVersion: string
}

/**
 * `/api/config.support_email`：配了、像个邮箱、而且不带会把 `mailto:` 地址截断的字符（`?`、`#`、`&`、`%`）才用。
 * 不合格的值当作没配，界面上就不出现写信的入口。
 */
export function supportEmailOf(config: Pick<ApiConfig, 'support_email'> | undefined): string | null {
  const v = config?.support_email?.trim()
  return v && isPlausibleEmail(v) && !/[?#&%]/.test(v) ? v : null
}

/** 诊断信息，一项一行（`账号 ID：…`）。信的正文和对话框的「全部复制」都用它。 */
export function detailLines(t: TFunction, d: SupportDetails): string[] {
  const out: string[] = []
  if (d.accountId) out.push(`${t('help.details.account')}: ${d.accountId}`)
  if (d.hubVersion) out.push(`${t('help.details.hubVersion')}: ${d.hubVersion}`)
  out.push(`${t('help.details.webVersion')}: ${d.webVersion}`)
  return out
}

function subjectOf(t: TFunction, topic: SupportTopic): string {
  switch (topic) {
    case 'general':
      return t('help.mail.subjectGeneral')
    case 'quota':
      return t('help.mail.subjectQuota')
    case 'suspended':
      return t('help.mail.subjectSuspended')
  }
}

/**
 * 写给运营者的 `mailto:` 链接。主题带上账号 id（管理员拿它到 `/admin` 搜，`?q=` 正好等于 id 时命中）；正文先留一行让用户写，
 * 分隔线下面是诊断信息。主题和正文按 RFC 6068 做百分号编码（空格是 `%20`，不是 `+`），换行用 CRLF。
 */
export function supportMailto(email: string, t: TFunction, topic: SupportTopic, d: SupportDetails): string {
  const base = subjectOf(t, topic)
  const subject = d.accountId ? t('help.mail.subjectWithAccount', { subject: base, id: d.accountId }) : base
  const body = [t('help.mail.placeholder'), '', '', '--', ...detailLines(t, d)].join('\r\n')
  return `mailto:${email}?subject=${encodeURIComponent(subject)}&body=${encodeURIComponent(body)}`
}
