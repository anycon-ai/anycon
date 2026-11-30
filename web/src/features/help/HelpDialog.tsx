// 「帮助与反馈」对话框（spec/web.md § 4.15，ADR-67 第 6 条）：账号菜单和登录页都能打开。
// 两个渠道：GitHub Issues（bug、功能建议）和这个 hub 运营者的支持邮箱（账号问题、额度、举报；配了才有）。
// 下面列出账号 id 和两边的版本号，各带复制按钮，给不用 `mailto:` 的人用。对话框只是打开链接，什么都不发给 hub。
import { AlertTriangle, ExternalLink, Mail } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useConfig } from '@/api/queries'
import { APP_VERSION } from '@/lib/constants'
import { CopyButton } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { detailLines, ISSUES_URL, type SupportDetails } from './support'
import { useSupportContact } from './SupportEmailLink'

/** `accountId`：登录了才有（登录页上没有）。 */
export function HelpDialog({ open, onOpenChange, accountId }: { open: boolean; onOpenChange: (open: boolean) => void; accountId?: string }) {
  const { t } = useTranslation()
  const config = useConfig()
  const contact = useSupportContact('general', accountId)
  const details: SupportDetails = { accountId, hubVersion: config.data?.version, webVersion: APP_VERSION }
  const rows: { key: string; label: string; value: string }[] = [
    ...(accountId ? [{ key: 'account', label: t('help.details.account'), value: accountId }] : []),
    ...(details.hubVersion ? [{ key: 'hub', label: t('help.details.hubVersion'), value: details.hubVersion }] : []),
    { key: 'web', label: t('help.details.webVersion'), value: APP_VERSION },
  ]

  return (
    <Dialog open={open} onOpenChange={onOpenChange} title={t('help.title')} description={t('help.intro')} closeLabel={t('common.close')} testId="help-dialog">
      <div className="space-y-5 text-sm">
        <section className="space-y-2" data-testid="help-issues">
          <h3 className="font-medium">{t('help.issuesTitle')}</h3>
          <p className="text-fg-muted">{t('help.issuesBody')}</p>
          <p className="flex items-start gap-2 rounded-md border border-warning/40 bg-warning-subtle p-2.5 text-xs text-warning">
            <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden />
            <span>{t('help.issuesPrivacy')}</span>
          </p>
          <a href={ISSUES_URL} target="_blank" rel="noopener noreferrer" className="inline-flex items-center gap-1.5 font-medium text-accent-text hover:underline" data-testid="help-issues-link">
            <ExternalLink className="size-4" aria-hidden />
            {t('help.issuesLink')}
          </a>
        </section>

        {contact ? (
          <section className="space-y-2" data-testid="help-support">
            <h3 className="font-medium">{t('help.supportTitle')}</h3>
            <p className="text-fg-muted">{t('help.supportBody')}</p>
            <a href={contact.href} className="inline-flex items-center gap-1.5 font-medium text-accent-text hover:underline" data-testid="help-support-link">
              <Mail className="size-4" aria-hidden />
              {t('help.supportLink', { email: contact.email })}
            </a>
          </section>
        ) : null}

        <section className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <h3 className="font-medium">{t('help.detailsTitle')}</h3>
            <CopyButton text={detailLines(t, details).join('\n')} label={t('help.copyAll')} testId="help-copy-all" />
          </div>
          <dl className="divide-y divide-border rounded-md border border-border" data-testid="help-details">
            {rows.map((r) => (
              <div key={r.key} className="flex items-center gap-3 px-3 py-2" data-testid={`help-detail-${r.key}`}>
                <dt className="shrink-0 text-fg-muted">{r.label}</dt>
                <dd className="min-w-0 flex-1 truncate text-right font-mono text-xs">{r.value}</dd>
                <CopyButton text={r.value} iconOnly label={t('help.copyItem', { item: r.label })} />
              </div>
            ))}
          </dl>
          <p className="text-xs text-fg-subtle">{t('help.nothingSent')}</p>
        </section>
      </div>
    </Dialog>
  )
}
