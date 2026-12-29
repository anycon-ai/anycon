import { readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { FLOW_REASONS } from '@/features/todos/flowReasons'
import { EXPLAINED_ERROR_CODES } from '@/features/session/errors'
import { parseSecurityEvent } from '@/features/sync/securityEvent'
import type { AgentStatus, DiffFileStatus, EnrollMethod, ErrorCode, EnrollResult, GitAction, LinkBlock, NodeLogLevel, NotifyCategory, PullRequestState, SecurityEventKind, SessionStatus, SyncOutcome, TurnDoneReason, WorktreeState } from '@/protocol'
import type { PushErrorCode } from '@/features/push/actions'
import { MIRROR_AGENT_ISSUES, MIRROR_MODES } from '@/features/mirror/agent'
import { MIRROR_LINK_ERRORS, type MirrorCandidateBlock } from '@/features/mirror/links'
import { NOTICE_EXTRA_KEYS, NOTICE_TEXT_KEYS } from '@/features/session/notice'
import type { SubagentActivity } from '@/features/session/subagents'
import type { AgentDisplayState, TaskDisplayStatus } from '@/features/session/tasks'
import type { UnsupportedReason } from '@/features/push/browser'
import type { PushStatus } from '@/features/push/usePush'
import { PREVIEW_DAEMON_REASONS, PREVIEW_HUB_CODES } from '@/features/preview/errors'
import type { PreviewLocalCode } from '@/features/preview/ticket'
import { unlockErrorKeys } from '@/features/unlock/errors'
import { ADMIN_ERROR_CODES, ADMIN_SCOPED_ERROR_CODES } from '@/features/admin/errors'
import { AUDIT_EVENTS } from '@/features/admin/audit'
import type { AdminSection } from '@/features/admin/AdminLayout'
import type { AttentionItem, DependencyState } from '@/features/admin/health'
import { ACCOUNT_SORTS, AUDIT_PRESETS } from '@/features/admin/search'
import type { ApiAdminSample, SeriesRange } from '@/api/types'
import { ACCOUNT_TABS } from '@/pages/AdminAccountPage'
import { OAUTH_ERROR_CODES, OAUTH_PROVIDERS } from '@/lib/oauth'
import { SCENES } from '@/features/onboarding/diagram'
import type { PairErrorCode } from '@/transport/client'
import type { NodeConnState } from '@/transport/connection'
import type { Unreachable } from '@/lib/unreachable'
import en from './en.json'
import zh from './zh.json'

type Json = { [k: string]: string | Json }

function leaves(obj: Json, prefix = ''): string[] {
  return Object.entries(obj).flatMap(([k, v]) => (typeof v === 'string' ? [prefix + k] : leaves(v, `${prefix}${k}.`)))
}
/** i18next 复数后缀 `_one` / `_other` 归一成基础 key。 */
const base = (k: string): string => k.replace(/_(one|other|zero|two|few|many)$/, '')

const enKeys = new Set(leaves(en as Json).map(base))
const zhKeys = new Set(leaves(zh as Json).map(base))

const srcDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((f) => {
    const p = join(dir, f)
    if (statSync(p).isDirectory()) return sourceFiles(p)
    return /\.(ts|tsx)$/.test(f) && !/\.test\.|test\//.test(p) ? [p] : []
  })
}

describe('i18n', () => {
  it('English and Chinese have exactly the same keys', () => {
    expect([...enKeys].filter((k) => !zhKeys.has(k))).toEqual([])
    expect([...zhKeys].filter((k) => !enKeys.has(k))).toEqual([])
  })

  it('every static t("…") key used in the source exists in both languages', () => {
    const used = new Set<string>()
    for (const f of sourceFiles(srcDir)) for (const m of readFileSync(f, 'utf8').matchAll(/\bt\(\s*'([A-Za-z0-9_.]+)'/g)) used.add(m[1]!)
    const missing = [...used].filter((k) => !enKeys.has(k) || !zhKeys.has(k))
    expect(missing).toEqual([])
    expect(used.size).toBeGreaterThan(200)
  })

  it('has no empty strings', () => {
    expect(leaves(en as Json).filter((k) => !k)).toEqual([])
    const flat = (o: Json): string[] => Object.values(o).flatMap((v) => (typeof v === 'string' ? [v] : flat(v)))
    expect(flat(en as Json).filter((v) => v.trim() === '')).toEqual([])
    expect(flat(zh as Json).filter((v) => v.trim() === '')).toEqual([])
  })

  it('registers separate localized notices for an offline and an unavailable agent', () => {
    expect(NOTICE_TEXT_KEYS.agent_disconnected).toBe('notice.agentDisconnected')
    expect(NOTICE_TEXT_KEYS.agent_unavailable).toBe('notice.agentUnavailable')
    for (const { notice } of [en, zh]) expect(notice.agentUnavailable).not.toBe(notice.agentDisconnected)
  })

  // 动态拼出来的 key：用 Record<联合类型, true> 让编译器保证枚举完整
  it('covers every value of the enums used to build dynamic keys', () => {
    const agentStatus: Record<AgentStatus, true> = { ready: true, loading: true, disabled: true, not_installed: true, not_authenticated: true, unsupported_version: true, error: true }
    const sessionStatus: Record<SessionStatus, true> = { queued: true, starting: true, running: true, waiting_permission: true, idle: true, ended: true, error: true, interrupted: true }
    const unreachable: Record<Unreachable, true> = { hub: true, connecting: true, node: true, rejected: true }
    const nodeConn: Record<NodeConnState, true> = { hub_disconnected: true, hub_connecting: true, hub_authed: true, peer_offline: true, noise_handshaking: true, ready: true, noise_failed: true }
    const subagentActivity: Record<SubagentActivity, true> = { running: true, background: true, done: true, error: true, stopped: true }
    // 后台任务（`task` 事件）：任务状态、workflow 里 agent 的状态都是拼 key 用的
    const taskStatus: Record<TaskDisplayStatus, true> = { running: true, completed: true, failed: true, cancelled: true, stopped: true }
    const agentState: Record<AgentDisplayState, true> = { queued: true, running: true, done: true, failed: true, skipped: true, stopped: true }
    const errCode: Record<ErrorCode, true> = { invalid: true, invalid_settings: true, agent_unavailable: true, node_busy: true, busy: true, already_resolved: true, exists: true, not_found: true, forbidden: true, unsupported: true, protocol_mismatch: true, internal: true }
    const turnReason: Record<TurnDoneReason, true> = { completed: true, cancelled: true, error: true, max_turns: true, budget: true }
    const pairErr: Record<PairErrorCode | 'retry' | 'generic', true> = {
      hub_unavailable: true, invalid_code: true, not_found: true, timeout: true, peer_gone: true, rate_limited: true, quota: true, forbidden: true,
      handshake_failed: true, no_identity: true, cancelled: true, ack_invalid: true, key_changed: true, retry: true, generic: true,
    }
    const linkBlock: Record<LinkBlock, true> = { hidden: true, sensitive: true, workspace: true, data_dir: true, filesystem_root: true }
    // ADR-34：worktree / git 的枚举，都用来拼 key
    const worktreeState: Record<WorktreeState, true> = { creating: true, active: true, kept: true, removed: true, missing: true, failed: true }
    const gitAction: Record<GitAction, true> = {
      worktree_created: true, worktree_failed: true, worktree_removed: true, worktree_kept: true, worktree_restored: true, worktree_missing: true,
      sync_up_to_date: true, sync_merged: true, sync_conflicts: true, sync_aborted: true,
    }
    const syncOutcome: Record<SyncOutcome, true> = { up_to_date: true, merged: true, conflicts: true, aborted: true }
    const diffFileStatus: Record<DiffFileStatus, true> = { added: true, modified: true, deleted: true, renamed: true }
    const prState: Record<PullRequestState, true> = { open: true, draft: true, merged: true, closed: true }
    // `data.reason`（daemon.md § 10.1）：同步 base / 建会话 / 查状态 / 删 worktree 的原因，按原因查专门的说法
    const gitReasons = [
      'not_worktree_ready', 'bad_base', 'uncommitted_changes', 'merge_in_progress', 'fetch_failed', 'git_failed', 'worktree_missing', 'not_git',
      // daemon 实现里还有的原因
      'worktree_creating', 'worktree_failed', 'not_worktree', 'worktree_not_active', 'no_merge_in_progress', 'no_commits', 'worktree_remove_failed',
      // 已归档的会话不能 send / sync_base
      'archived', 'unarchive_failed',
    ]
    // `SessionGitStatus.pr_error`
    const prErrors = ['no_pr', 'gh_not_installed', 'gh_not_authenticated', 'no_remote', 'error']
    const apiCodes = ['unauthorized', 'invalid_token', 'forbidden', 'csrf', 'not_found', 'invite_invalid', 'invite_expired', 'invite_used', 'bad_request', 'unsupported_media_type', 'payload_too_large', 'rate_limited', 'internal', 'network', 'email_taken', 'invalid_code', 'last_login_method', 'push_endpoint_not_allowed', 'device_not_found', 'subscription_not_found', 'invalid_email',
      // multi 模式（账号删除、管理员管理）
      'reauth_required', 'bootstrap_admin', 'cannot_modify_self', 'admin_by_config',
      // 账号停用（ADR-67）
      'account_suspended', 'target_is_admin']
    // Web Push / 邮箱通知（ADR-37）：浏览器不能推送的原因、推送动作的错误、通知类别、推送卡片的状态、推送文案
    const pushUnsupported: Record<UnsupportedReason, true> = { insecure: true, no_service_worker: true, no_push: true, ios_install: true }
    const pushErrors: Record<PushErrorCode, true> = { dismissed: true, denied: true, no_registration: true, subscribe_failed: true, unsubscribe_failed: true }
    const notifyCategories: Record<NotifyCategory, true> = { permission_requested: true, turn_finished: true, error: true, session_idle: true, follow_up: true, twin_question: true, flow_waiting: true, enroll_requested: true, security: true }
    const pushStatus: Record<PushStatus, true> = { loading: true, unsupported: true, unavailable: true, denied: true, off: true, on: true }
    const sessionPushKeys = ['permissionRequested', 'turnFinished', 'error', 'sessionIdle', 'followUp']
    // 账号内接入（ADR-36）：失败原因、安全事件、审计动作、状态，全是拼 key 用的枚举
    const enrollMethod: Record<EnrollMethod, true> = { scan: true, code: true, password: true }
    const securityKeys: Record<SecurityEventKind, string> = {
      device_enrolled: 'deviceEnrolled',
      password_failures: 'passwordFailures',
      password_locked: 'passwordLocked',
      password_changed: 'passwordChanged',
      settings_changed: 'settingsChanged',
      twin_linked: 'twinLinked',
      twin_unlinked: 'twinUnlinked',
      direct_enabled: 'directEnabled',
      direct_disabled: 'directDisabled',
      mirror_source_linked: 'mirrorSourceLinked',
      mirror_source_unlinked: 'mirrorSourceUnlinked',
      mirror_target_linked: 'mirrorTargetLinked',
      mirror_target_unlinked: 'mirrorTargetUnlinked',
      mirror_target_trust_on: 'mirrorTargetTrustOn',
      mirror_target_trust_off: 'mirrorTargetTrustOff',
      unknown: 'unknownEvent',
    }
    for (const kind of Object.keys(securityKeys).filter((kind) => kind !== 'unknown')) {
      expect(parseSecurityEvent({ kind, ts_ms: 1 })?.kind).toBe(kind)
    }
    const enrollResult: Record<EnrollResult, true> = { approved: true, denied: true, completed: true, failed: true, expired: true }
    const passwordState: Record<'unset' | 'enabled' | 'disabled' | 'locked', true> = { unset: true, enabled: true, disabled: true, locked: true }
    const unlockEntries = ['scan', 'approve', 'code', 'password']
    const unlockSteps = ['connecting', 'starting', 'waitingScan', 'waitingApproval', 'enterCode', 'deriving', 'verifying', 'handshaking', 'confirming']
    // 预览（ADR-39）：本地条件、hub 令牌接口的错误码、daemon 的 `forbidden` 原因都是拼 key 用的
    const previewLocal: Record<PreviewLocalCode, true> = { no_device_token: true, no_node_key: true, bad_template: true, bad_label: true }
    const auditActions = ['requested', 'approved', 'denied', 'code', 'completed', 'failed', 'password_set', 'password_cleared', 'password_locked', 'settings']
    // 节点设置「限制」（ADR-43）：daemon 白名单里的每个键都要有文案（白名单是 crates/daemon/src/remote_config.rs 的 `SPECS`）。
    // daemon 加了键而这里没跟上，页面会退回显示键名，所以让测试在这里红
    const remoteConfig = readFileSync(resolve(srcDir, '../../crates/daemon/src/remote_config.rs'), 'utf8').split('#[cfg(test)]')[0]!
    const limitKeys = [...remoteConfig.matchAll(/key: "([a-z_]+\.[a-z_]+)"/g)].map((m) => m[1]!)
    const limitEnums: Record<string, string[]> = {
      'worktree.default': ['worktree', 'local'],
      'notify.turn_finished': ['always', 'when_unwatched', 'never'],
      'log.level': ['error', 'warn', 'info', 'debug', 'trace'],
    }
    const logLevels: Record<NodeLogLevel, true> = { trace: true, debug: true, info: true, warn: true, error: true }
    const adminSections: Record<AdminSection, true> = { overview: true, accounts: true, audit: true, system: true, invites: true }
    const depStates: Record<DependencyState, true> = { ok: true, error: true, unused: true, not_configured: true }
    const seriesRanges: Record<SeriesRange, true> = { '24h': true, '7d': true, '30d': true }
    const attentionKinds: Record<AttentionItem['kind'], true> = { database_down: true, dependency_failing: true, login_fail: true, rate_limited: true, quota_rejected: true }
    const sampleKeys: Record<Exclude<keyof ApiAdminSample, 'ts_ms'>, true> = {
      online_accounts: true, online_devices: true, online_daemons: true, online_clients: true, connections: true, previews: true, accounts: true, devices: true,
      login_ok: true, login_fail: true, accounts_created: true, ws_auth_fail: true, rate_limited: true, quota_rejected: true, envelopes_forwarded: true, envelopes_undelivered: true,
      emails_sent: true, emails_failed: true, pushes_sent: true, pushes_failed: true,
    }
    const mirrorBlocks: Record<MirrorCandidateBlock, true> = { linked: true, offline: true, unsupported: true, sourceOff: true }
    const want: string[] = [
      ...Object.keys(mirrorBlocks).map((k) => `mirror.blocked.${k}`),
      ...Object.values(MIRROR_AGENT_ISSUES),
      ...Object.values(MIRROR_MODES).flat(),
      ...Object.values(MIRROR_LINK_ERRORS),
      ...limitKeys.map((k) => `nodeSettings.limits.keys.${k}.label`),
      ...new Set(limitKeys.map((k) => `nodeSettings.limits.sections.${k.split('.')[0]}`)),
      ...Object.entries(limitEnums).flatMap(([k, vs]) => vs.map((v) => `nodeSettings.limits.options.${k}.${v}`)),
      ...Object.keys(logLevels).map((l) => `nodeSettings.logs.levels.${l}`),
      ...unlockErrorKeys(),
      ...unlockEntries.flatMap((k) => [`unlock.entries.${k}.title`, `unlock.entries.${k}.hint`]),
      ...unlockSteps.map((k) => `unlock.steps.${k}`),
      ...Object.keys(enrollMethod).map((k) => `security.method.${k}`),
      ...Object.values(securityKeys).map((key) => `security.${key}`),
      'security.passwordCleared',
      ...Object.keys(enrollResult).map((k) => `approve.${{ approved: 'approvedBy', denied: 'deniedBy', completed: 'completed', failed: 'failed', expired: 'expired' }[k as EnrollResult]}`),
      ...Object.keys(passwordState).map((k) => `enrollTab.state.${k}`),
      ...auditActions.map((k) => `enrollTab.audit.${k}`),
      ...Object.keys(previewLocal).map((k) => `preview.errors.local.${k}`),
      ...PREVIEW_HUB_CODES.map((k) => `preview.errors.hub.${k}`),
      ...PREVIEW_DAEMON_REASONS.map((k) => `preview.errors.${k}`),
      ...Object.keys(agentStatus).map((k) => `agent.status.${k}`),
      ...Object.keys(sessionStatus).map((k) => `status.session.${k}`),
      ...Object.keys(nodeConn).map((k) => `status.node.${k}`),
      ...Object.keys(unreachable).map((k) => `status.unreachable.${k}`),
      ...Object.keys(unreachable).filter((k) => k !== 'node').flatMap((k) => [`unreachable.${k}`, `errors.unreachable.${k}`]),
      ...Object.keys(subagentActivity).map((k) => `info.subagentState.${k}`),
      ...Object.keys(taskStatus).map((k) => `task.status.${k}`),
      ...Object.keys(agentState).map((k) => `task.agentState.${k}`),
      // notice：code → 文案（features/session/notice.ts）；activity 按有没有次数 / 倒计时选的几句
      ...Object.values(NOTICE_TEXT_KEYS),
      ...NOTICE_EXTRA_KEYS,
      'activity.retrying', 'activity.retryingIn', 'activity.retryingAttempt', 'activity.retryingAttemptIn', 'activity.compacting',
      ...Object.keys(errCode).map((k) => `errors.rpc.${k}`),
      // 和操作无关的 `data.reason`（`describePlaceError`）
      'errors.reason.disk_not_responding', 'errors.reason.permission_denied',
      ...Object.keys(turnReason).map((k) => `turn.reason.${k}`),
      ...Object.keys(pairErr).map((k) => `pair.errors.${k}`),
      ...SCENES.map((k) => `onboarding.security.scenes.${k}`),
      ...apiCodes.map((k) => `errors.api.${k}`),
      ...Object.keys(pushUnsupported).map((k) => `notifications.push.unsupported.${k}`),
      ...Object.keys(pushErrors).map((k) => `notifications.push.errors.${k}`),
      ...Object.keys(notifyCategories).map((k) => `notifications.categories.label.${k}`),
      // 「经过」里流程暂停原因的文案（`flowReasons.ts` 的 Record 保证枚举齐全）
      ...Object.keys(FLOW_REASONS).map((k) => `todos.history.flow.reason.${k}`),
      ...Object.keys(pushStatus).map((k) => `notifications.push.status.${k}`),
      ...sessionPushKeys.map((k) => `push.${k}`),
      // `error` 事件里有本地化说明的 code（features/session/errors.ts）
      ...EXPLAINED_ERROR_CODES.map((k) => `agentError.${k}`),
      'task.stopErrors.not_found', 'task.outputErrors.not_found', 'task.outputErrors.unsupported',
      'agentError.resetsAt', 'agentError.limitScopeModel', 'agentError.usage_limit_resets',
      // 关联已有目录（ADR-33）：按错误码查专门的说法（`describeErrorIn`）
      ...['forbidden', 'exists', 'invalid', 'not_found'].map((k) => `project.linkErrors.${k}`),
      ...['busy', 'invalid', 'not_found'].map((k) => `project.removeErrors.${k}`),
      // 文件浏览：daemon 的 `not_found` / `forbidden` / `invalid` 和本地的几种失败（`describeFsError`）
      ...['offline', 'not_found', 'forbidden', 'invalid', 'image_unsupported', 'bad_data', 'changed'].map((k) => `files.errors.${k}`),
      ...['forbidden', 'invalid', 'not_found', 'protected_sensitive', 'protected_data_dir'].map((k) => `folderPicker.errors.${k}`),
      // `LinkBlock`（workspace.browse 的 blocked）：Record 让编译器保证枚举完整
      ...Object.keys(linkBlock).map((k) => `folderPicker.blocked.${k}`),
      ...Object.keys(worktreeState).map((k) => `worktree.state.${k}`),
      // 改动标签里 worktree 不可用时的说明（active / kept 以外的状态）
      ...Object.keys(worktreeState).filter((k) => k !== 'active' && k !== 'kept').map((k) => `git.tab.${k}`),
      ...Object.keys(gitAction).map((k) => `git.event.${k}`),
      ...Object.keys(diffFileStatus).map((k) => `git.file.${k}`),
      ...Object.keys(prState).map((k) => `git.pr.state.${k}`),
      ...gitReasons.map((k) => `git.errors.${k}`),
      ...prErrors.map((k) => `git.pr.error.${k}`),
      ...Object.keys(syncOutcome).map((k) => `git.sync_result.${k}`),
      // 已归档会话的输入区说明、新建会话「工作位置」读 git 信息时的占位
      'session.archivedHint', 'workspace.reading', 'workspace.readingBlocked',
      // 运行 / 等审批时不能归档，base 是提交时的 PR 消息
      'info.archiveBusy', 'git.messages.prDefault',
      'login.invite_invalid', 'login.invite_expired', 'login.invite_used',
      // multi 模式的登录页文案（EmailLogin 用 `signUp` 选 key）
      'login.emailHintSignUp', 'login.emailSentSignUp', 'login.emailVerifySignUp',
      // OAuth：`?oauth_error=` 的每个码、每个提供方的名字、用量页每一行
      ...OAUTH_ERROR_CODES.map((k) => `oauth.errors.${k}`),
      'oauth.errors.generic', 'oauth.provider.unknown',
      ...OAUTH_PROVIDERS.map((k) => `oauth.provider.${k}`),
      ...['devices', 'daemons', 'connections', 'dailyPairings'].flatMap((k) => [`quota.rows.${k}.label`, `quota.rows.${k}.hint`]),
      // 管理页（ADR-67）：审计的事件名、按操作区分的错误说法；`Trans` 里的文案 key 不是 `t('…')`，单独列出
      ...AUDIT_EVENTS.map((k) => `admin.audit.events.${k}`),
      ...ADMIN_ERROR_CODES.map((k) => `admin.errors.${k}`),
      ...Object.entries(ADMIN_SCOPED_ERROR_CODES).flatMap(([scope, codes]) => codes.map((k) => `admin.errors.${scope}.${k}`)),
      // 管理控制台（ADR-68）：模块、依赖状态、采样字段、排序、预设、时间范围、详情页标签、「需要注意」的种类
      ...Object.keys(adminSections).map((k) => `admin.nav.${k}`),
      ...Object.keys(depStates).map((k) => `admin.deps.state.${k}`),
      ...['database', 'smtp', 'push', 'github', 'google'].map((k) => `admin.deps.names.${k}`),
      ...Object.keys(sampleKeys).map((k) => `admin.series.${k}`),
      ...ACCOUNT_SORTS.map((k) => `admin.accounts.sort.${k}`),
      ...AUDIT_PRESETS.map((p) => `admin.auditPage.preset.${p.id}`),
      ...Object.keys(seriesRanges).map((k) => `admin.system.ranges.${k}`),
      ...ACCOUNT_TABS.map((k) => `admin.account.tabs.${k}`),
      ...Object.keys(attentionKinds).map((k) => `admin.attention.${k}`),
      'login.suspendedContact', 'quota.needMore',
      'setup.step1', 'setup.step2', 'setup.step3',
      'pair.steps.connecting', 'pair.steps.deriving', 'pair.steps.matching', 'pair.steps.handshaking', 'pair.steps.confirming', 'pair.steps.verifying',
      'permission.allowedBy', 'permission.deniedBy', 'system.thinking', 'system.current',
    ]
    expect(limitKeys.length).toBeGreaterThanOrEqual(12)
    expect(want.filter((k) => !enKeys.has(k) || !zhKeys.has(k))).toEqual([])
  })
})
