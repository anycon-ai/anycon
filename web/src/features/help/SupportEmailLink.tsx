// 指向这个 hub 运营者的支持邮箱的几处入口（ADR-67 第 6 条）：停用横幅、登录页的停用提示、配额页的「需要更多额度？」。
// 地址来自 `/api/config.support_email`，没配就什么都不显示。
import { Mail } from 'lucide-react'
import { Trans, useTranslation } from 'react-i18next'
import { useConfig, useMe } from '@/api/queries'
import { APP_VERSION } from '@/lib/constants'
import { cn } from '@/ui/cn'
import { supportEmailOf, supportMailto, type SupportTopic } from './support'

export interface SupportContact {
  email: string
  /** 填好主题和正文的 `mailto:` 链接。 */
  href: string
}

/** 配了支持邮箱时给地址和填好的 `mailto:`；`accountId` 没有（还没登录）时信里就不带账号 id。 */
export function useSupportContact(topic: SupportTopic, accountId?: string): SupportContact | null {
  const { t } = useTranslation()
  const config = useConfig()
  const email = supportEmailOf(config.data)
  if (!email) return null
  return { email, href: supportMailto(email, t, topic, { accountId, hubVersion: config.data?.version, webVersion: APP_VERSION }) }
}

/** 状态横幅右侧的「写信给运营者」（样子同横幅里的按钮）。账号 id 取已经拉过的 `/api/me`。 */
export function SupportEmailAction({ topic = 'suspended' }: { topic?: SupportTopic }) {
  const { t } = useTranslation()
  const me = useMe()
  const contact = useSupportContact(topic, me.data?.id)
  if (!contact) return null
  return (
    <a
      href={contact.href}
      data-testid="banner-support-email"
      title={contact.email}
      className="inline-flex h-control-sm shrink-0 items-center gap-1.5 rounded-md border border-border-strong px-3 text-control-sm font-medium whitespace-nowrap text-fg hover:bg-bg-hover"
    >
      <Mail className="size-4" aria-hidden />
      {t('help.writeToOperator')}
    </a>
  )
}

/**
 * 一句带邮箱链接的话。`i18nKey` 的文案里用 `<mail>{{email}}</mail>` 标出链接的位置。
 * 没配支持邮箱时返回 null。
 */
export function SupportEmailLine({ i18nKey, topic, accountId, className, testId }: { i18nKey: string; topic: SupportTopic; accountId?: string; className?: string; testId?: string }) {
  const { t } = useTranslation()
  const contact = useSupportContact(topic, accountId)
  if (!contact) return null
  return (
    <p className={cn('text-sm', className)} data-testid={testId}>
      <Trans t={t} i18nKey={i18nKey} values={{ email: contact.email }} components={{ mail: <a href={contact.href} className="font-medium underline underline-offset-2" data-testid={testId ? `${testId}-link` : undefined} /> }} />
    </p>
  )
}
