// hub HTTP 响应的形状（docs/spec/hub.md § 2）。hub 的 HTTP 不在 crates/protocol 里，所以这里手写。
import type { DeviceKind, NotifyCategory } from '@/protocol'

/** hub 的运行模式：`single`（自托管，邀请制）或 `multi`（公共 hub，开放注册、有配额）。 */
export type HubMode = 'single' | 'multi'
/** 支持的 OAuth 登录方（GitHub / Google）。 */
export type OAuthProvider = 'github' | 'google'
/** 登录方式。`/api/config` 和 `/api/me` 的 `login_methods` 都是这几个值，顺序是 github、google、email、token。 */
export type LoginMethod = OAuthProvider | 'email' | 'token'

export interface ApiConfig {
  /** `single` / `multi`；认不出的值按 `single` 处理（见 `isMultiMode`）。 */
  mode: string
  public_url?: string
  /**
   * 启用的登录方式：`github` / `google`（配了 OAuth 才有）、`email`（配了 SMTP 才有，ADR-37）、
   * `token`（只有 `single`）。
   */
  login_methods: LoginMethod[]
  protocol_version: number
  version: string
  queue_enabled?: boolean
  /** Web Push 的 VAPID 公钥（base64url，65 字节未压缩点）。 */
  vapid_public_key?: string | null
  /** hub 能发 Web Push（有 VAPID 密钥）。 */
  push_available?: boolean
  /** 预览 origin 的模板（如 `https://{label}.aiplace.app`，hub.md § 13.1）；没配预览是 `null`。 */
  preview_origin_template?: string | null
  /** 服务条款的地址（hub 的 `ANYCON_TERMS_URL`）；没配时没有这个字段。登录页据此显示链接。 */
  terms_url?: string
  /** 隐私政策的地址（`ANYCON_PRIVACY_URL`）；没配时没有这个字段。 */
  privacy_url?: string
  /**
   * 写信联系这个 hub 运营者的地址（`ANYCON_SUPPORT_EMAIL`，ADR-67）：「帮助与反馈」、停用横幅、登录页的停用提示和配额页指向它。
   * 没配时没有这个字段。
   */
  support_email?: string
}
export interface ApiMe {
  id: string
  display_name: string
  email?: string | null
  /** 有效管理员（库里的标记，或 `multi` 下邮箱在 `ANYCON_ADMIN_EMAILS` 里）。 */
  is_admin: boolean
  /** 这个账号现在真能用来登录的方式（已配置 + 已绑定）。只剩一种时它不能被移除。 */
  login_methods: LoginMethod[]
}
/** `GET /api/me/identities` 的一行：已关联的 OAuth 身份。hub 不存也不返回用户名、邮箱和 subject。 */
export interface ApiIdentity {
  provider: OAuthProvider
  created_at_ms: number
}
/**
 * `GET /api/quota`：当前用量和上限。`*_max` 为 `null` 表示不限（`single` 恒为 `null`）。
 * `daily_pairings` 是滚动 24 小时内发起的配对与接入次数（`pair_begin` / `enroll_begin`；加入配对 `pair_join` 不计）。
 */
export interface ApiQuota {
  devices: number
  devices_max: number | null
  daemons: number
  daemons_max: number | null
  connections: number
  connections_max: number | null
  daily_pairings: number
  daily_pairings_max: number | null
}
/** `GET /api/admin/accounts` 的一行（只有元数据）。 */
export interface ApiAdminAccount {
  id: string
  display_name: string
  email?: string | null
  /** 有效管理员。 */
  is_admin: boolean
  /** 管理员身份来自 `ANYCON_ADMIN_EMAILS`：在管理页取消不了，要改 hub 配置。 */
  admin_by_config: boolean
  created_at_ms: number
  /** 账号被停用的时间；只在被停用时出现（hub.md § 2.7）。 */
  suspended_at_ms?: number | null
  /** 未吊销的设备数（ADR-68 第 2 条）。这三项列表里总有；类型上写成可选，详情的账号行和测试数据可以不带。 */
  devices?: number
  /** 任一设备最近一次被看到的时间；从没有过就不出现。 */
  last_seen_ms?: number | null
  /** 此刻有永久连接在线。 */
  online?: boolean
}
/** `GET /api/admin/accounts/:id` 里的账号行：列表那一行，被停用时多操作者和备注。 */
export interface ApiAdminAccountFull extends ApiAdminAccount {
  /** 停用它的管理员的账号 id。 */
  suspended_by?: string | null
  /** 管理员写的备注，只给管理员看。 */
  suspend_note?: string | null
}
/** 账号详情里的一台设备（未吊销的）。不含 IP 前缀（hub.md § 5）。 */
export interface ApiAdminDevice {
  id: string
  name: string
  /** `daemon` / `web` / `cli` / `sdk` / `twin` / `mirror`；更新的 hub 可能多出别的值，原样显示。 */
  kind: string
  platform: string
  origin?: string | null
  created_at_ms: number
  last_seen_ms?: number | null
  online: boolean
  /** 它此刻这条连接报的客户端版本；只在在线时有。 */
  version?: string | null
}
/** 单独设的配额：每一项是 1–10000 的整数，`null` 是用 hub 的默认值（`ANYCON_QUOTA_*`）。 */
export interface ApiQuotaOverride {
  devices: number | null
  daemons: number | null
  connections: number | null
  daily_pairings: number | null
}
/** 账号详情里的配额（只在 `multi`）：用量和**生效**的上限（同 `GET /api/quota`），加单独设的值。 */
export interface ApiAdminQuota extends ApiQuota {
  override: ApiQuotaOverride
}
/** `GET /api/admin/accounts/:id`（hub.md § 2.4）。 */
export interface ApiAdminAccountDetail {
  account: ApiAdminAccountFull
  /** 只有种类，含义同 `GET /api/me`。 */
  login_methods: LoginMethod[]
  devices: ApiAdminDevice[]
  /** 未过期的浏览器会话的个数（不给 UA 和 IP 前缀）。 */
  browser_sessions: number
  /** 只在 `multi` 里有。 */
  quota?: ApiAdminQuota
}
/**
 * `GET /api/admin/audit` 的一行（hub.md § 9）。`detail` 只有元数据（方式、操作者的账号 id、计数……），形状随事件不同。
 * hub 还会给登录类事件带 `ip_prefix` / `user_agent`，管理页不显示（ADR-67 第 5 条）。
 */
export interface ApiAuditEntry {
  id: number
  ts_ms: number
  event: string
  account_id?: string | null
  device_id?: string | null
  /** 管理员对别的账号做的操作：操作者的账号 id（ADR-68 第 4 条）。升级之前的行没有。 */
  actor_id?: string | null
  detail?: Record<string, unknown> | null
}
export interface ApiBrowserSession {
  id: string
  user_agent: string
  ip_prefix: string
  created_at_ms: number
  last_seen_ms: number
  current: boolean
}
export interface ApiToken {
  id: string
  label: string
  created_at_ms: number
  last_used_ms?: number | null
}
export interface ApiDevice {
  id: string
  name: string
  kind: DeviceKind
  platform: string
  origin?: string | null
  created_at_ms: number
  last_seen_ms?: number | null
  online: boolean
  paired_with: string[]
}
/** `GET /api/invites` 不含明文 code，明文只在创建时返回一次。 */
export interface ApiInvite {
  id: string
  note?: string | null
  created_at_ms?: number
  expires_at_ms: number
  used?: boolean
  used_by?: string | null
  used_at_ms?: number | null
}
export interface ApiInviteCreated {
  id: string
  code: string
  url: string
  expires_at_ms: number
}
/** `GET /api/admin/status` 里的一项依赖（ADR-68 第 5、7 条）。`ok` 只有 `database` 有（这次请求现查）；别的只在 hub 真用到时记录时间。 */
export interface ApiAdminDependency {
  /** `database` / `smtp` / `push` / `github` / `google`；更新的 hub 可能多出别的名字，原样显示。 */
  name: string
  configured: boolean
  ok?: boolean
  last_ok_ms?: number | null
  last_error_ms?: number | null
}
/** 计数器（从 hub 启动算起；采样里是每个桶的增量）。只有数量，没有账号、设备、IP 的维度。 */
export interface ApiAdminCounters {
  login_ok: number
  login_fail: number
  accounts_created: number
  ws_auth_fail: number
  rate_limited: number
  quota_rejected: number
  envelopes_forwarded: number
  envelopes_undelivered: number
  emails_sent: number
  emails_failed: number
  pushes_sent: number
  pushes_failed: number
}
/**
 * `GET /api/admin/status`（ADR-68 第 7 条），按组给。在线计数是 hub 内存里此刻的数（只有数量），计数器和依赖状态重启后清零。
 * `config.quota_defaults` 和 `config.admin_emails` 只在 `multi` 里有。
 */
export interface ApiAdminStatus {
  instance: { mode: string; version: string; started_at_ms: number; uptime_ms: number }
  online: {
    /** 全部连接：设备、配对用的临时连接、预览连接。 */
    connections: number
    devices: number
    accounts: number
    /** 有至少一台非 daemon 设备在线的账号。 */
    accounts_with_client: number
    daemons: number
    clients: number
    /** 最近 60 秒内转发过或收到过 `data` 信封的设备连接。 */
    active_1m: number
    pairing_in_progress: number
    previews: number
  }
  accounts: { total: number; suspended: number; custom_quota: number; new_24h: number; new_7d: number; new_30d: number }
  storage: { backend: string; db_size_bytes: number; devices: number; audit_rows: number; queue_enabled: boolean }
  dependencies: ApiAdminDependency[]
  counters: ApiAdminCounters
  /** 此刻在线的永久连接按（设备类型，自报的版本）计数，最多的 20 组；`version` 是客户端自己报的字符串，只当纯文本显示。 */
  client_versions: { items: { kind: string; version: string; count: number }[]; other: number }
  config: {
    login_methods: string[]
    /** `daily_pairings` 是 `null` 时每日配对次数不限。 */
    quota_defaults?: { devices: number; daemons: number; connections: number; daily_pairings: number | null }
    preview_enabled: boolean
    support_email_set: boolean
    /** `ANYCON_ADMIN_EMAILS` 的个数（不是地址）。 */
    admin_emails?: number
    audit_retention_days: number
    sample_retention_days: number
    metrics_enabled: boolean
  }
}
/** `GET /api/admin/series` 的一个桶：`ts_ms` 是桶的开始；在线计数和总数是桶里的最大值，计数器是桶里的增量之和。 */
export interface ApiAdminSample extends ApiAdminCounters {
  ts_ms: number
  online_accounts: number
  online_devices: number
  online_daemons: number
  online_clients: number
  connections: number
  previews: number
  accounts: number
  devices: number
}
/** 趋势的时间范围：`24h` 是 5 分钟一点，`7d` 1 小时一点，`30d` 4 小时一点。 */
export type SeriesRange = '24h' | '7d' | '30d'
/** `GET /api/admin/series?range=`：按时间从早到晚；没有数据的桶不出现（hub 停着的时段）。 */
export interface ApiAdminSeries {
  step_ms: number
  points: ApiAdminSample[]
}
/** `GET /api/admin/lookup?q=`：`q` 正好等于账号 id、设备 id（含已吊销的）或邮箱时命中；否则 `404 not_found`。 */
export interface ApiAdminLookup {
  account_id: string
  matched: 'account' | 'device' | 'email'
}

/** `GET /api/push/subscriptions` 的一行：按设备（浏览器）存，endpoint 只给主机名（路径本身是个凭据）。 */
export interface ApiPushSubscription {
  id: string
  device_id: string
  /** hub 附带的设备名；没有就在 `/api/devices` 里按 `device_id` 查。 */
  device_name?: string
  endpoint_host: string
  created_at_ms: number
}
/** `POST /api/push/subscriptions` 的请求体：`PushSubscription.toJSON()` 加上本浏览器的 web 设备 id。 */
export interface ApiPushSubscribe {
  device_id: string
  endpoint: string
  keys: { p256dh: string; auth: string }
}
/** `POST /api/push/test` 的结果（hub.md § 2.3）：推送服务的回应。`status` 是推送服务回的 HTTP 状态码，只在 `error` 时可能有（连不上就没有）。 */
export interface ApiPushTestResult {
  result: 'ok' | 'gone' | 'error'
  status?: number
}

/** `POST /api/preview/tokens` 的结果（hub.md § 13.3）：预览令牌 24 小时有效，`origin` 是 `https://<label>.<预览域名>[:端口]`。 */
export interface ApiPreviewToken {
  token: string
  origin: string
  expires_at_ms: number
}

/** 通知偏好里的一个类别（hub.md § 6.3）：走不走 Web Push、走不走邮件。 */
export interface ApiNotificationPref {
  category: NotifyCategory
  push: boolean
  email: boolean
}
export interface ApiNotifications {
  categories: ApiNotificationPref[]
  /** 配了 SMTP 且账号绑定了邮箱。 */
  email_available: boolean
  push_available: boolean
}
