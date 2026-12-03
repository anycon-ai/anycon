import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { useRouter } from '@tanstack/react-router'
import { useQueryClient } from '@tanstack/react-query'
import { AlertTriangle, KeyRound, LifeBuoy, Ticket } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { ApiError } from '@/api/client'
import { keys, loginWithInvite, loginWithToken, useConfig, useMe } from '@/api/queries'
import { CenterLayout } from '@/components/CenterLayout'
import { LanguageMenu } from '@/components/LanguageMenu'
import { EmailLogin } from '@/features/auth/EmailLogin'
import { LegalNotice } from '@/features/auth/LegalNotice'
import { OAuthButtons } from '@/features/auth/OAuthButtons'
import { HelpDialog } from '@/features/help/HelpDialog'
import { SupportEmailLine } from '@/features/help/SupportEmailLink'
import { consumeAccountDeleted } from '@/lib/accountDeleted'
import { focusAfterFailure } from '@/lib/focus'
import { clearInvite, readInvite } from '@/lib/invite'
import { clearPendingPairCode } from '@/lib/loginRedirect'
import { rateLimitedText } from '@/features/auth/rateLimit'
import { safeRedirect } from '@/lib/nav'
import { configuredProviders, isMultiMode, oauthErrorText } from '@/lib/oauth'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Card, Skeleton } from '@/ui/Misc'

/**
 * 登录页（spec/web.md § 4.1）。顺序：GitHub / Google → 邮箱 → token（只在 hub 提供时，有别的方式就折叠起来），
 * hub 配了服务条款 / 隐私政策的地址时最下面是指向它们的一行；卡片下面是语言切换和「帮助与反馈」（登录不进来的人也找得到，ADR-67）。
 * Web UI 里账号只在这一页创建（邀请页也转到这里）。
 * `oauthError` / `provider`：OAuth 回调失败时 hub 重定向带回来的 `?oauth_error=&provider=`。
 * 账号被停用（token / 邮箱验证码登录的 `403 account_suspended`，OAuth 的 `oauth_error=account_suspended`）时，表单上方是一条
 * 说明，配了支持邮箱就带上它。
 */
export function LoginPage({ redirect, oauthError, provider }: { redirect?: string; oauthError?: string; provider?: string }) {
  const { t } = useTranslation()
  const router = useRouter()
  const qc = useQueryClient()
  const config = useConfig()
  const me = useMe()
  const [token, setToken] = useState('')
  const [tokenOpen, setTokenOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  /** token 表单的错误（显示在输入框下面）。 */
  const [error, setError] = useState<string | null>(null)
  /** 「接受邀请」的错误（显示在邀请卡片里，token 表单可能是折叠着的）。 */
  const [inviteError, setInviteError] = useState<string | null>(null)
  const tokenInput = useRef<HTMLInputElement>(null)
  const inviteButton = useRef<HTMLButtonElement>(null)
  const [suspended, setSuspended] = useState(false)
  const [helpOpen, setHelpOpen] = useState(false)
  const showSuspended = suspended || oauthError === 'account_suspended'
  const multi = isMultiMode(config.data)
  // `multi` 没有邀请：以前留在 sessionStorage 里的码不再有意义
  const invite = multi ? null : readInvite()

  // 登录后回到 redirect（只有路径：配对链接的短码不在 URL 里，由 /pair 自己从 sessionStorage 取，见 loginRedirect.ts）
  const goBack = useCallback((): void => {
    const target = safeRedirect(redirect)
    // 暂存的短码只对 /pair、/setup 有用；去别处就别留着
    if (!/^\/(?:pair|setup)(?:[?#]|$)/.test(target)) clearPendingPairCode()
    router.history.replace(target)
  }, [router, redirect])

  // 已登录（比如在另一个标签页登录过）：直接进去
  useEffect(() => {
    if (me.data) {
      clearInvite()
      goBack()
    }
  }, [me.data, goBack])

  // 接受邀请失败：按钮在请求期间是禁用的，焦点掉到了 <body> 上；按钮恢复之后把焦点还给它（说明连在它上面）
  useEffect(() => {
    if (inviteError && !busy) focusAfterFailure(inviteButton.current)
  }, [inviteError, busy])

  // 删账号后整页跳过来的：提示一次（标记在 sessionStorage，读完就删）
  useEffect(() => {
    if (consumeAccountDeleted()) toast.success(t('settings.deleteAccountDone'))
  }, [t])

  const methods = config.data?.login_methods ?? []
  const providers = configuredProviders(methods)
  const tokenEnabled = methods.includes('token')
  const emailEnabled = methods.includes('email')
  const hasOtherMethod = emailEnabled || providers.length > 0
  // 有别的方式时，token 折叠在「使用 token」后面（spec/web.md § 4.1）；只开了 token 就直接是 token 表单
  const tokenFolded = tokenEnabled && hasOtherMethod && !tokenOpen
  const subtitle = multi ? t('login.subtitleMulti') : providers.length > 0 ? t('login.subtitleLinked') : emailEnabled ? t(tokenEnabled ? 'login.subtitleEmail' : 'login.subtitleEmailOnly') : t('login.subtitle')

  /** 失败的说明；账号被停用时返回 null（表单上方另有说明）。 */
  const explain = (e: unknown): string | null => {
    if (e instanceof ApiError) {
      if (e.status === 429) return rateLimitedText(t, e.retryAfter ?? 60)
      if (e.code === 'account_suspended') {
        setSuspended(true)
        return null
      }
      if (e.code === 'invite_invalid' || e.code === 'invite_expired' || e.code === 'invite_used') return t(`login.${e.code}`)
      if (e.code === 'invalid_token' || e.status === 401) return t('login.invalidToken')
      if (e.status === 0) return t('login.network')
      return e.message
    }
    return t('login.network')
  }

  const done = async (): Promise<void> => {
    clearInvite()
    await qc.invalidateQueries({ queryKey: keys.me })
    goBack()
  }

  // 「登录」按钮不因为框是空的而禁用：提交时说一声，焦点回到输入框
  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault()
    if (!token.trim()) {
      setError(t('login.tokenEmpty'))
      focusAfterFailure(tokenInput.current)
      return
    }
    setBusy(true)
    setError(null)
    setSuspended(false)
    try {
      await loginWithToken(token.trim())
      await done()
    } catch (err) {
      setError(explain(err))
      focusAfterFailure(tokenInput.current)
    } finally {
      setBusy(false)
    }
  }

  const acceptInvite = async (): Promise<void> => {
    if (!invite) return
    setBusy(true)
    setInviteError(null)
    try {
      await loginWithInvite(invite)
      await done()
    } catch (err) {
      setInviteError(explain(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <CenterLayout>
      <Card className="p-5">
        <h1 className="text-lg font-semibold">{t('login.title')}</h1>
        <p className="mt-1 text-sm text-fg-muted">{subtitle}</p>

        {config.isLoading ? (
          <div className="mt-5 space-y-3">
            <Skeleton className="h-9" />
            <Skeleton className="h-9" />
          </div>
        ) : config.isError ? (
          <p role="alert" className="mt-5 text-sm text-danger">
            {t('login.configError')}
          </p>
        ) : (
          <div className="mt-5 space-y-5">
            {showSuspended ? (
              <div role="alert" className="rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm text-danger" data-testid="login-suspended">
                <p className="flex items-start gap-2">
                  <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
                  <span>{t('login.suspended')}</span>
                </p>
                <SupportEmailLine i18nKey="login.suspendedContact" topic="suspended" className="mt-2 pl-6" testId="login-suspended-email" />
              </div>
            ) : oauthError ? (
              <p role="alert" className="flex items-start gap-2 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm text-danger" data-testid="oauth-error" data-code={oauthError}>
                <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
                <span>{oauthErrorText(t, oauthError, provider)}</span>
              </p>
            ) : null}

            {invite ? (
              <div className="rounded-md border border-accent/40 bg-accent-subtle p-3 text-sm">
                <p className="flex items-center gap-2 font-medium">
                  <Ticket className="size-4" /> {t('login.invited')}
                </p>
                <Button ref={inviteButton} variant="primary" className="mt-3 w-full" loading={busy} onClick={() => void acceptInvite()} aria-describedby={inviteError ? 'login-invite-error' : undefined} data-testid="login-invite-accept">
                  {t('login.acceptInvite')}
                </Button>
                {inviteError ? (
                  <p id="login-invite-error" role="alert" className="mt-2 text-sm text-danger" data-testid="login-invite-error">
                    {inviteError}
                  </p>
                ) : null}
                {providers.length > 0 ? <p className="mt-2 text-xs text-fg-muted">{t('login.invitedOauth')}</p> : null}
              </div>
            ) : null}

            {providers.length > 0 ? <OAuthButtons providers={providers} publicUrl={config.data?.public_url} next={safeRedirect(redirect)} invite={invite} /> : null}
            {providers.length > 0 && (emailEnabled || (tokenEnabled && !tokenFolded)) ? <Divider label={t('login.or')} /> : null}

            {emailEnabled ? <EmailLogin onSignedIn={done} onSuspended={() => setSuspended(true)} autoFocus={!invite && providers.length === 0} signUp={multi} /> : null}

            {tokenEnabled && !tokenFolded ? (
              <form onSubmit={(e) => void submit(e)} noValidate className="space-y-3">
                <Field label={t('login.tokenLabel')} htmlFor="login-token" hint={t('login.tokenHint')} error={error} announce>
                  {/* token 就是这个账号的登录凭据：`current-password` 让密码管理器能存、能填（spec/web.md § 4.1） */}
                  <Input
                    ref={tokenInput}
                    id="login-token"
                    name="token"
                    data-testid="login-token-input"
                    type="password"
                    autoComplete="current-password"
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    required
                    autoFocus={!invite && (!hasOtherMethod || tokenOpen)}
                    value={token}
                    onChange={(e) => {
                      setToken(e.target.value)
                      setError(null)
                    }}
                    placeholder="anycon_…"
                    aria-invalid={error ? true : undefined}
                  />
                </Field>
                <Button type="submit" variant="primary" className="w-full" loading={busy} icon={<KeyRound className="size-4" />} data-testid="login-submit">
                  {t('login.submit')}
                </Button>
              </form>
            ) : null}
            {tokenFolded ? (
              <button type="button" onClick={() => setTokenOpen(true)} className="text-sm text-accent-text underline-offset-2 hover:underline" data-testid="login-use-token">
                {t('login.useToken')}
              </button>
            ) : null}
            {!tokenEnabled && !hasOtherMethod ? <p className="text-sm text-fg-muted">{t('login.noMethods')}</p> : null}
            <LegalNotice termsUrl={config.data?.terms_url} privacyUrl={config.data?.privacy_url} />
          </div>
        )}
      </Card>
      <div className="mt-4 flex flex-wrap items-center justify-center gap-x-5 gap-y-2">
        <LanguageMenu />
        <button type="button" onClick={() => setHelpOpen(true)} className="inline-flex items-center gap-1.5 text-xs text-fg-subtle hover:text-fg hover:underline" data-testid="login-help">
          <LifeBuoy className="size-3.5" aria-hidden />
          {t('help.title')}
        </button>
      </div>
      {helpOpen ? <HelpDialog open onOpenChange={setHelpOpen} /> : null}
    </CenterLayout>
  )
}

function Divider({ label }: { label: string }) {
  return (
    <div className="flex items-center gap-3 text-xs text-fg-subtle">
      <span className="h-px flex-1 bg-border" />
      {label}
      <span className="h-px flex-1 bg-border" />
    </div>
  )
}
