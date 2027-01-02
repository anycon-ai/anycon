# Hub 功能规格

> 细化 [architecture.md § 2.1 / § 3](../architecture.md) 和 [protocol.md § 8](../protocol.md#8-控制消息hub--设备)。本文列出 hub 对外的**全部表面**：HTTP 路由、WebSocket 行为、数据表、限速与配额、日志纪律。字段名以 `crates/protocol` 和 hub 的代码（`crates/hub/src/http`）为准，本文是设计说明。

## 1. 一条判据

hub 的每个功能都要能回答一个问题：**这个功能需要看消息内容吗？** 需要，就不属于 hub。

由此 hub 只有五类事：账号、设备与路由、配对与接入撮合、通知转发、静态文件。下面所有章节都是这五类的展开。

## 2. HTTP 表面

> **实现范围**：静态与健康、`/api/config`、`/auth/logout`；登录：`POST /auth/token` · `/auth/invite`（仅 `single`）、邮箱验证码（`/auth/email/*`，配了 SMTP 才有；`multi` 里对没注册的邮箱也发码、验证通过就建账号；[ADR-37](../decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)）、GitHub / Google（`/auth/oauth/*` · `/auth/callback/*`，配了凭据的提供方才有，两种模式都有；[ADR-40](../decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)）；账号：`/api/me`（含 `sessions`、`email`、`identities`、`notifications`、`tokens`（仅 `single`））、`DELETE /api/me`、`/api/devices`、`/api/quota`、`/api/invites`（仅 `single`）、`/api/push/*`（Web Push）；管理：`/api/admin/status` · `series` · `lookup` · `audit` · `accounts`（搜索、过滤、排序、详情、授予 / 取消管理员、停用、单独配额、踢掉浏览器会话、吊销设备、删除，仅管理员，只含账号元数据；[ADR-68](../decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里)）；`/metrics`（配了 `ANYCON_METRICS_TOKEN` 才有）。passkey 不在内（见 [roadmap](../roadmap.md)）；`/api/config` 里的 `queue_enabled` 恒为 `false`。

两种模式（`ANYCON_MODE`，[architecture.md § 3](../architecture.md#3-运行模式)）在 HTTP 表面上的差别：

| | `single` | `multi` |
|---|---|---|
| bootstrap 管理员账号和 token | 有 | 没有（不生成、不读写 `admin-token`） |
| `POST /auth/token`、`POST /auth/invite`、`/api/me/tokens*`、`/api/invites*` | 有 | 路由不挂：`404 not_found`，没登录也一样 |
| 注册 | 只能凭邀请：邀请链接，或 OAuth 登录时带邀请码；邮箱验证码只给已绑定邮箱的账号 | 开放：第一次邮箱验证码或 OAuth 登录就建账号 |
| 配额（`auth_ok.quota`、`quota_update`、§ 7.1） | 不启用 | 启用 |
| 管理员 | bootstrap 账号，加上库里被授予的 | `ANYCON_ADMIN_EMAILS` 里的邮箱，加上库里被授予的 |

已有的 `single` 数据库可以直接切到 `multi`：账号和设备原样保留，token 和邀请登录停止工作；原来的管理员账号要有邮箱（且配了 SMTP）或 OAuth 身份才登录得进来。

### 2.1 静态与健康

| 路径 | 说明 |
|---|---|
| `/`、`/assets/*`、`/manifest.webmanifest`、`/sw.js`、`/THIRD-PARTY-LICENSES.txt` | 嵌入的 Web UI（最后一个是 Web UI 里 npm 包的许可证清单，构建时生成）。所有不匹配 `/api`、`/auth`、`/v1` 的路径回退到 `index.html`（SPA 路由） |
| `POST /capture` | Web UI 的「分享到 anycon」（PWA `share_target`，multipart，[web.md § 8](web.md#8-pwa)）。**只在有这个处理的 service worker 没接管这次导航时**才会到这里（没有这个处理的 service worker 在管这个页面时：（1）这个 origin 上还没有已激活的 service worker（第一次打开后还没装好，或用户清掉了站点数据而应用仍留在主屏）；（2）管着页面的是没有这个处理的旧版本 service worker——本项目的更新策略是用户确认后才换新（`registerType: 'prompt'`，不 `skipWaiting`、不 `clients.claim`），所以升级前就装着应用的用户，在接受更新、或关掉这个应用的所有窗口和标签页之前都是这种情况（重新加载不会让等待中的新 service worker 生效）；（3）浏览器或配置里 service worker 不可用、被禁用。被浏览器停掉的 service worker 不在其中：有 `fetch` 事件时浏览器会把它唤醒。浏览器是否在新 service worker 就绪之前就把新 manifest 里的分享入口露给系统，没有验证过，按「可能」对待）：接管时 service worker 自己拦下这个 POST，分享的内容留在浏览器里。hub 回 `303 See Other`，`Location: /capture`，并**把请求体丢弃（按帧读出来、立刻丢掉，最多读 1 MiB，不缓冲、不解析、不存、不进日志）**：处理器没有 `Multipart` / `Bytes` / `String` 这类提取器，请求体大小不触发 4xx；读掉 1 MiB 以内的请求体是为了让客户端在还在发的时候不会因为连接被关而收不到响应（hyper 只会自己丢弃很小的、没读的请求体，大一点的直接关连接，Windows 上客户端会因此丢掉响应）；超过 1 MiB 的不再读就回答，客户端可能看到连接中止，这是接受的。请求日志只有方法、路由模板和状态码。不在 `/api`、`/auth` 下，所以没有 CSRF 头检查：跨站表单 POST 到这里只会得到一个重定向。那一次分享的文字经过了 hub 和它前面的反代：在 hub 前面终止 TLS 的反代（或 CDN / 隧道）看得到请求体，它记不记取决于它的配置，hub 管不到；hub 自己不解析、不存、不记它，页面打开的是空的输入条，那一次分享丢了（[architecture.md § 5.6](../architecture.md#56-威胁模型)）。`GET /capture` 是 SPA 的页面 |
| `GET /healthz` | 进程活着。返回版本号，不查库 |
| `GET /readyz` | 数据库可用、migration 已跑完。反代和容器编排用这个 |
| `GET /metrics` | Prometheus 文本格式（exposition format 0.0.4）。只在配了 `ANYCON_METRICS_TOKEN`（至少 16 个字符，不能含空白和控制字符，否则启动报错，两种模式都校验）时有，没配 `404 not_found`。请求要带 `Authorization: Bearer <token>`：没带、不是 `Bearer`、token 不对都是 `401 unauthorized`（带 `WWW-Authenticate: Bearer`），比较是常数时间的（比两边的哈希）；登录 cookie 不算数。内容：§ 11 的十二个计数器（`anycon_hub_<名字>_total`，counter，从启动算起）、此刻的在线计数（gauge：`anycon_hub_online_connections`、`_online_devices`、`_online_accounts`、`_online_accounts_with_client`、`_online_daemons`、`_online_clients`、`_active_connections_1m`、`_pairing_in_progress`、`_online_previews`，含义同 `GET /api/admin/status` 的 `online`）和 `anycon_hub_build_info{version,mode} 1`。标签里没有账号、设备、IP。它和管理页读的是同一组计数器。token 不进日志（请求日志只有方法、路由模板和状态码）。[ADR-68](../decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里) 第 8 条 |
| `GET /api/config` | 公开配置：`mode`、`public_url`、启用的登录方式 `login_methods`（顺序固定：`github`、`google`（配了对应的 OAuth 凭据）、`email`（配了 SMTP）、`token`（仅 `single`）；只有 `single` 且配了 SMTP 时是 `["email","token"]`）、是否开启队列、`vapid_public_key`（恒有值）、`push_available`（恒 `true`：VAPID 密钥缺失 hub 起不来）、协议版本、`preview_origin_template`（配了预览时如 `"https://{label}.aiplace.app"`，否则 `null`，§ 13）、`terms_url` / `privacy_url`（`ANYCON_TERMS_URL` / `ANYCON_PRIVACY_URL`，服务条款和隐私政策的地址，登录页据此显示链接；没配的那个不出现在响应里）、`support_email`（`ANYCON_SUPPORT_EMAIL`，用户写信联系这个 hub 的运营者的地址，Web UI 的「帮助与反馈」和停用、配额的提示里显示它；没配就不出现，[ADR-67](../decisions.md#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)）。登录页和客户端启动时拉一次，不需要认证 |

**安全头**：HTML 响应（`index.html` 和 SPA 回退，含 304）带 `Content-Security-Policy`；JSON 和静态资源不带：

```
default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
connect-src 'self' ws://127.0.0.1:18900 ws://127.0.0.1:18901 … ws://127.0.0.1:18909;
img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:;
worker-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'
```

配了预览（§ 13）时在 `frame-ancestors` 前面多一段 `frame-src <预览 scheme>://*.<预览域名>[:端口];`，Web UI 才能用 iframe 内嵌预览。没有 `unsafe-inline` 的脚本（`index.html` 里不能有内联脚本，主题脚本是外置文件）；`connect-src` 让页面只能连 hub 自己，外加本机回环上本地直连的 10 个端口（18900–18909 逐个列出，不用通配；[ADR-80](../decisions.md#adr-80-本地直连web-ui-经回环地址直接连本机的-daemon)，[protocol.md § 12](../protocol.md#12-本地直连)）；`img-src` 里没有 `https:`，所以 Markdown 里的远程图片加载不出来（Web UI 另外把它们默认渲染成「点击加载」的占位）。HTML 响应另带 `Cross-Origin-Opener-Policy: same-origin`；所有响应带 `X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`、`X-Frame-Options: DENY`。CSP 的作用是限制页面能加载什么、能向哪里发请求（挡被注入内容、第三方脚本和外泄通道）；**它挡不住 hub 自己下发的脚本**——Web UI 的代码由 hub 下发，这是 [architecture.md § 5.6](../architecture.md#56-威胁模型) 里单独声明的信任前提。反代不要覆盖或去掉这些头。

### 2.2 认证 `/auth/*`

登录只发生在 Web UI。所有写操作都要求 `Content-Type: application/json` 且带 `X-Anycon: 1` 头，配合 `SameSite=Lax` cookie 挡 CSRF。

**session cookie**：值是 32 字节随机数的 hex（库里只存哈希），属性 `Path=/; HttpOnly; SameSite=Lax`，不设 `Domain`。`ANYCON_PUBLIC_URL` 是 https，或者请求经由 https 时带 `Secure`。名字跟着 `Secure` 走（[ADR-66](../decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)）：带 `Secure` 时是 `__Host-anycon_session`，不带时（http：本机开发、局域网直连）是 `anycon_session`。浏览器只接受安全来源种的、不带 `Domain`、`Path=/` 的 `__Host-` cookie，所以同一个可注册域名下别的子域种不出这个名字，没法用另一个会话顶掉登录态。读的时候，`ANYCON_PUBLIC_URL` 是 https 就只认带前缀的名字；是 http 时两个都认，带前缀的优先。

| 路径 | 说明 |
|---|---|
| `POST /auth/token` | `{ token }` → 设 session cookie。仅 `single` 模式（`multi` 里 `404 not_found`）。失败按 IP 限速 |
| `POST /auth/passkey/register/begin` · `finish` | 已登录状态下绑定 passkey。`begin` 返回 WebAuthn 创建选项 |
| `POST /auth/passkey/login/begin` · `finish` | 免密登录。支持 conditional UI（浏览器自动填充） |
| `POST /auth/email/send` | `{ email }` → `200 { ok, resend_after_secs }`；邮箱格式不对 `400 invalid_email`；没配 SMTP 时这几条邮箱路由都是 `404 not_found`。**总是** 200（防枚举），邮件在后台任务里发，响应时间不随邮箱是否注册变化，限速也与邮箱是否注册无关。`single` 只给已绑定邮箱的账号发码（ADR-37），不能用邮箱注册；`multi` 对任何合法邮箱都发码（开放注册） |
| `POST /auth/email/verify` | `{ email, code }`（码容忍 `123 456` / `123-456`）。成功 `204` + cookie；码不对、过期、用过、不存在、邮箱格式不对一律 `401 invalid_code`（不说是哪一种），失败的响应一律在请求开始后至少 250 ms 才发出（不让响应时间暴露邮箱是否绑定）；每个码**尝试** 5 次就作废（找码、加尝试次数、比对在一条原子的 SQL 里完成，并发猜测也只有 5 次机会）；比对成功时原子认领，并发提交同一个码只有一个成功。码对了之后：邮箱属于某个账号 → 登录它；`multi` 里没有账号用这个邮箱 → 以这个邮箱建账号（显示名取邮箱 `@` 之前的部分，审计 `account_created { method: email }`）再登录，两个请求同时为同一个新邮箱建号时输的一方登录赢家建的那个账号；`single` 里这种情况（码发出之后邮箱被解绑）和码不对一样处理 |
| `GET /auth/oauth/:provider/start` | 302 到 provider 的授权页。`:provider` 是 `github` 或 `google`，没配凭据或不认识 → `404 not_found`。query：`next`、`link=1`、`invite`。见 § 2.2.1 |
| `GET /auth/callback/:provider` | provider 授权后的回调。**成功和失败都是 `302`**，见 § 2.2.1 |
| `POST /auth/logout` | 删当前 web session |

**被停用的账号**（§ 2.7）登录不了：`POST /auth/token`、`POST /auth/email/verify` 在凭据校验通过之后、建会话之前检查，回 `403 account_suspended`（凭据不对时照旧是 `401`，不透露账号状态）；验证码照常发送，`/auth/email/send` 的响应和别的邮箱一样。OAuth 回调重定向带 `oauth_error=account_suspended`（§ 2.2.1）。停用时这个账号的浏览器会话已经删掉了；按 cookie 查会话时还会再查一次账号状态，被停用的账号的 cookie 一律当作没登录（`401`）。

### 2.2.1 OAuth 登录

两种模式都有，配了 `ANYCON_OAUTH_<P>_CLIENT_ID` / `_CLIENT_SECRET` 的提供方才存在（[deploy.md § 3.1](../deploy.md#31-登录方式的配置)）。授权码流程 + PKCE（S256）+ `state`；账号怎么匹配、关联、创建见 [architecture.md § 3.2](../architecture.md#32-账号与身份)，取舍见 [ADR-40](../decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)。

**`GET /auth/oauth/:provider/start`**

- query：`next=<路径>`（登录后回到哪里）、`link=1`（已登录的账号关联这个身份）、`invite=<码>`（仅 `single`：新用户凭邀请码注册；`multi` 里忽略）。`next` 只收站内路径：以 `/` 开头、不以 `//` 或 `/\` 开头、没有控制字符、不超过 512 字节，否则丢掉（回 `/`）
- 每个 IP 每分钟 20 次，超了 `429`
- 回调只回得到公网地址（`redirect_uri` 是 `${ANYCON_PUBLIC_URL}/auth/callback/<provider>`）。请求的 `Host` 不是 `ANYCON_PUBLIC_URL` 的主机（和端口）时，先 `302` 到公网地址上的同一路径和 query，在那里重新开始。目标只由配置里的公网地址拼出，不用 `Host` 拼链接；这一跳至多一次：跳转地址的 query 末尾带标记 `hop=1`，带着它的请求不再跳转，直接按公网地址上的请求处理（所以反代改写了 `Host` 也不会循环）。标记只管跳转：处理请求之前先从参数里去掉，不进 `oauth_states`，也不会带给提供方。所以反代还是要传原始 `Host`（[deploy.md § 4](../deploy.md#4-反向代理)）
- `link=1` 需要登录态；没有 → `302 /login?oauth_error=not_signed_in&provider=<p>`，不去 provider
- 登记一次授权：随机 `state`（32 字节，hex）、PKCE verifier、用途（`login` / `link` / `invite`）、`next`、`link` 的账号或 `invite` 的邀请码哈希，写进 `oauth_states`（`state` 只存哈希），10 分钟有效。种 state cookie：`Max-Age=600; HttpOnly; SameSite=Lax`，`Secure` 和名字的规则同 session cookie——带 `Secure` 时是 `__Host-anycon_oauth=<state>; Path=/`（前缀要求 `Path=/`），不带时是 `anycon_oauth=<state>; Path=/auth/callback`。然后 `302` 到 provider 的授权地址，scope：GitHub `read:user user:email`，Google `openid email profile`

**`GET /auth/callback/:provider?code=&state=`**（失败时 provider 带的是 `?error=`）

- 响应永远是 `302`，带 `Cache-Control: no-store`，并清掉 state cookie。内部出错也是 302（`server_error`），不返回 JSON
- 校验 `state`：必须有；state cookie 必须和它一致（常数时间比较；`ANYCON_PUBLIC_URL` 是 https 时只认 `__Host-anycon_oauth`）；库里有、没过期、属于这个 provider。通过就**原子取走**（单次使用）。任何一条不满足 → `invalid_state`。cookie 把这次回调绑在发起授权的那个浏览器上：攻击者能让受害者的浏览器打开带攻击者 `state` 的回调地址，但种不下对应的 cookie（`__Host-` 前缀让同站的子域也种不下）
- provider 带回 `error=access_denied`（用户点了拒绝）→ `cancelled`；其他 `error`、缺 `code`、换 token 或取用户信息失败 / 超时 → `provider_error`
- 和 provider 的出站调用：每次（连接 + 请求 + 读完响应）10 秒超时，不跟随重定向，响应体最多 256 KiB。access token 只在内存里用来调用户信息接口，不存、不记日志。Google 调 userinfo 接口，不解析 `id_token`。GitHub 的 `/user/emails` 返回 `401` / `403` / `404`（授权里没有邮箱权限）时不算失败：照常登录，只是没有已验证邮箱；`5xx` 或超时 → `provider_error`
- `link` 用途：当前 session cookie 必须还是发起关联的那个账号（否则 `not_signed_in`）；身份已经在本账号 → 什么都不做算成功；已经在别的账号 → `identity_taken`；本账号在这个 provider 已经有别的身份 → `already_linked`。不碰账号的邮箱。审计 `identity_linked`
- `login` / `invite` 用途：`(provider, subject)` 已有账号 → 登录它；否则 provider **声明已验证**的邮箱等于某个账号的邮箱 → 把身份关联到那个账号并登录（审计 `identity_linked`；该账号在这个 provider 已有别的身份 → `already_linked`）；都没有 → `multi` 建新账号（邮箱 = 已验证的邮箱，没有就没邮箱；审计 `account_created { method: <provider> }`），`single` 带邀请码就兑换邀请建账号（`invite_invalid` / `invite_expired` / `invite_used`，审计 `account_created`、`invite_used`），不带 → `registration_closed`。建账号和绑身份（`single` 里还有兑换邀请）是库里的一个事务。**没有、未验证或读不到的邮箱从不用来匹配账号，也不会成为账号的邮箱**
- 成功：登录 / 邀请用途 → 设 session cookie，`302` 到 `next`（默认 `/`），审计 `login_ok { method: <provider> }`；关联用途 → `302 /settings/login?linked=<provider>`
- 失败：关联用途 → `302 /settings/login?oauth_error=<code>&provider=<p>`，其余 → `302 /login?oauth_error=<code>&provider=<p>`。`oauth_error` 码（稳定，Web UI 据此做 i18n）：`cancelled`、`provider_error`、`server_error`、`invalid_state`、`registration_closed`、`invite_invalid`、`invite_expired`、`invite_used`、`identity_taken`、`already_linked`、`not_signed_in`、`account_suspended`（登录或邀请用途对应到的账号被停用，§ 2.7）。`login` 用途在 `state` 校验通过之后的失败写审计 `login_fail { method: <provider> }`；`state` 本身就不对的请求不是一次登录尝试，不写

### 2.3 账号与设备 `/api/*`

全部要求登录态。

| 路径 | 说明 |
|---|---|
| `GET /api/me` | `{ id, display_name, email?, is_admin, login_methods }`。`is_admin` 是**有效**管理员（§ 2.4）。`login_methods` 是「现在能用来登录的方式」，顺序同 `/api/config`：`github` / `google`（账号绑了这个提供方的身份**且** hub 配了它）、`email`（绑定了邮箱**且** hub 配了 SMTP）、`token`（仅 `single`：bootstrap 管理员，或账号自己建过登录 token）。可以是空数组（受邀进来、没建 token、没绑邮箱）。解绑邮箱、解除身份、删登录 token 时的「最后一种登录方式」都按它判断 |
| `PATCH /api/me` | 改显示名 |
| `POST /api/me/email` · `POST /api/me/email/verify` · `DELETE /api/me/email` | 绑定 / 换绑邮箱：`{ email }` 发码（邮箱规范化为去空白 + 小写；已被别的账号占用 → `409 email_taken`；限速同 `/auth/email/send`），`{ email, code }` 生效，回更新后的 `/api/me`；错码是 **`400 invalid_code`**（不是 401：账号登录着，前端遇到 401 会当登录失效）；验证时被别人先占了 `409 email_taken`。解绑：账号没有别的登录方式时 `409 last_login_method`，没绑定过也是 `204`；和身份解除、登录 token 删除一起按账号串行（见下），并发的两次不会各自以为还剩一种。审计 `email_changed`（`detail.change` = `bound` / `changed` / `removed`，不记邮箱）。配了 SMTP 才存在 |
| `GET /api/me/sessions` · `DELETE /api/me/sessions/:id` | 浏览器登录会话列表（UA、IP 前缀、最近活动），可单个踢出 |
| `GET /api/me/tokens` · `POST` · `DELETE /:id` | 登录 token。`POST` 返回明文一次，库里存 blake2 哈希。删的是账号最后一个登录 token、而账号没有别的登录方式（绑定了邮箱且配了 SMTP、hub 配了的提供方的 OAuth 身份）→ `409 last_login_method`；`single` 的 bootstrap 管理员始终有 bootstrap token（它不是库里的行），所以删得掉自己名下的 token；`id` 不属于本账号 → `404 not_found`。和解绑邮箱、解除身份一起按账号串行（见下）。仅 `single`（`multi` 里 `404 not_found`） |
| `GET /api/me/passkeys` · `PATCH /:id`（改名）· `DELETE /:id` | |
| `GET /api/me/identities` · `DELETE /:provider` | OAuth 身份，两种模式都有。`GET` → `[{ provider: "github" \| "google", created_at_ms }]`；库里只存 `(provider, subject, account_id, created_at_ms)`，不存也不返回用户名、邮箱、头像和 access token。`DELETE` → `204`（没绑过也是 `204`）；`:provider` 不是 `github` / `google` → `404 not_found`；这是账号唯一的登录方式 → `409 last_login_method`（只有 hub 现在配了的提供方才算登录方式）；和解绑邮箱、删登录 token 一起按账号串行（见下）。审计 `identity_unlinked`。一个账号在一个提供方最多一个身份 |
| `GET /api/devices` | 本账号全部设备：id、名称、kind（`daemon` / `web` / `cli` / `sdk` / `twin`）、平台、origin（web 设备）、创建时间、最近在线、当前是否在线、与哪些设备配对。**也接受设备 token**（`Authorization: Bearer <device token>`，当前 token 或轮换后 60 秒宽限内的上一个 token 都认，§ 5；只读，返回内容和 cookie 登录时一样）：CLI 已经是这个 hub 上的设备时用它列节点，不必再登录一次（[spec/cli.md § 3.3](cli.md)）。带了 `Authorization` 头就只看它（不回退到 cookie）；token 不存在、已吊销、不是 `Bearer` 都是 `401 unauthorized`；设备所在的账号被停用是 `403 account_suspended`（§ 2.7，`POST /api/preview/tokens` 也一样）。设备 token 只开放这个接口和 `POST /api/preview/tokens`（§ 13.3，只认设备 token），`PATCH` / `DELETE` 和其余 `/api/*` 仍然只认登录 cookie |
| `PATCH /api/devices/:id` | 改名 |
| `DELETE /api/devices/:id` | 吊销：断连接、删配对、删 push 订阅。**只是 hub 侧的一半**，daemon 侧的公钥删除由客户端通过 `node.revoke_device` 完成；UI 两步一起做 |
| `GET /api/invites` · `POST` · `DELETE /:id` | 邀请链接。仅 `single`，管理员专用（`multi` 里 `404 not_found`，开放注册没有邀请）。单次使用、默认 7 天过期、可附备注。受邀者用链接兑换（`/auth/invite`），或者带着邀请码走 OAuth 登录（§ 2.2.1） |
| `GET /api/push/subscriptions` · `POST` · `DELETE /:id` | Web Push 订阅，按设备（浏览器）存（§ 6.1）。`POST { device_id, endpoint, keys: { p256dh, auth } }`：`device_id` 必须是本账号未吊销的 web 设备（否则 `404 device_not_found`）；endpoint 必须是 https 且主机在白名单里（否则 `400 push_endpoint_not_allowed`）；同一设备只留一条。`POST` 回 `200` 和这一行；`GET` 的行是 `{ id, device_id, device_name, endpoint_host, created_at_ms }`（endpoint 本身和密钥不回显）|
| `POST /api/push/test` | `{ device_id }`：给这台设备的订阅发一条测试推送（载荷 `{ "category": "test" }`），同步等推送服务的结果（最多 10 秒），回 `{ result: ok | gone | error, status? }`（`gone` 时顺手删了订阅）；设备没有订阅 `404 subscription_not_found`；`TTL: 60` |
| `GET /api/me/notifications` · `PUT` | 通知偏好：每个 `category` 走哪些渠道（push / email），见 § 6.3。`GET` → `{ categories: [{ category, push, email }]（每个类别一行，顺序固定：`permission_requested`、`turn_finished`、`error`、`session_idle`、`follow_up`、`twin_question`、`flow_waiting`、`enroll_requested`、`security`）, email_available（配了 SMTP 且账号绑定了邮箱）, push_available }`；`PUT { categories }` 可以只带要改的类别，回完整结果 |
| `GET /api/quota` | 本账号的用量和上限：`{ devices, devices_max, daemons, daemons_max, connections, connections_max, daily_pairings, daily_pairings_max }`。`*_max` 为 `null` 表示不限，`single` 里恒为 `null`；计数是真的（`daily_pairings` 在 `single` 里不计，恒为 0）。怎么数、在哪里检查见 § 7.1 |
| `DELETE /api/me` | 删自己的账号，两种模式都有。要求最近登录过：当前浏览器会话**创建**于 10 分钟之内（看创建时间，不看滑动续期后的过期时间），否则 `403 reauth_required`，客户端让用户退出再登录一次。`single` 的 bootstrap 管理员 → `409 bootstrap_admin`（先于 `reauth_required` 判断）。成功 `204` 并清 cookie。删除的内容和顺序见 § 2.6 |

### 2.4 管理 `/api/admin/*`

**有效管理员** = 库里的 `accounts.is_admin` 标记，**或者**（`multi` 且账号邮箱在 `ANYCON_ADMIN_EMAILS` 里）。这个判断只有一份实现，授权（所有 `/api/admin/*` 和 `single` 的邀请）和 `GET /api/me`、管理页的 `is_admin` 都用它，读取账号时现算，**不写回库里的标记**：改配置重启即生效，把邮箱从配置里去掉立刻失去权限。账号邮箱都是验证过的（邮箱验证码，或 OAuth 提供方声明已验证），所以邮箱本身证明了持有人。`single` 的 bootstrap 管理员是用 bootstrap token 登录的那个账号，它的账号 id 记在 `kv.bootstrap_admin_id` 里，每次启动都认这个 id，**不是**「库里最早的管理员」（管理员标记现在可以授予别的账号，`multi` 跑过一阵再切回 `single` 时，最早的管理员可能是个普通用户，bootstrap token 不能登录到别人的账号里）。这个键还没有时：库里有 `kv.admin_token_hash`（升级前 `single` 已经启动过，那时最早的管理员就是 bootstrap 账号）→ 沿用最早的管理员并记下来；这一步在**升级后第一次启动时就做，两种模式都做**（`multi` 不用这个账号，但管理员标记可能在 `multi` 里先被取消、被授予别人，等切回 `single` 再钉就认错了）。否则（全新的库）在 `single` 启动时新建一个 `admin` 账号，账号和记录在一个事务里写（中途崩溃不会留下没人记得的管理员账号）。记着的账号已经被删了 → 新建一个并记下来。记着的账号在库里不是管理员了（`multi` 期间被取消）→ 启动时把标记补回来（`single` 里取消不了它）。`single` 里的 `ANYCON_ADMIN_EMAILS` 被忽略（启动警告）。`multi` 里第一个管理员只能来自 `ANYCON_ADMIN_EMAILS`（除非直接改库），之后可以由管理员授予别人。取舍见 [ADR-40](../decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)。

| 路径 | 说明 |
|---|---|
| `GET /api/admin/status` | 分组的运行状态（[ADR-68](../decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里) 第 7 条）：<br>`instance`：`mode`、`version`、`started_at_ms`、`uptime_ms`。<br>`online`：此刻的在线计数——`connections`（全部连接，含配对用的临时连接和预览连接）、`devices`（永久连接）、`accounts`（有永久连接在线的账号）、`accounts_with_client`（有非 daemon 设备在线的账号，即有人开着客户端）、`daemons` / `clients`（永久连接按设备类型分）、`active_1m`（最近 60 秒内转发过或收到过 `data` 信封的永久连接）、`pairing_in_progress`（进行中的配对撮合加接入会话；还在等人输入短码的登记不算）、`previews`（预览连接）。都从 hub 内存里的路由表、撮合表和接入会话表现算，重启后从零开始。重启前可以看它判断会打断多少人（会打断什么见 § 3.1「关停」）。<br>`accounts`：`total`、`suspended`、`custom_quota`（有单独配额的）、`new_24h` / `new_7d` / `new_30d`（按 `created_at_ms`）。<br>`storage`：`backend`（`sqlite` / `postgres`）、`db_size_bytes`、`devices`（未吊销的）、`audit_rows`（一次 `COUNT(*)`）、`queue_enabled`（恒 `false`）。<br>`dependencies`：固定五项、固定顺序 `database`、`smtp`、`push`、`github`、`google`，每项 `{ name, configured, ok?, last_ok_ms?, last_error_ms? }`。`ok` 只有 `database` 有（这次请求 ping 一次）；其余四项只有被动记下的最近一次成功 / 失败的时间（§ 11），从启动起还没用到过就都没有。`configured`：`smtp` 是配了 SMTP，`push` 恒 `true`（VAPID 密钥缺失 hub 起不来），`github` / `google` 是配了凭据。<br>`counters`：§ 11 的十二个计数器，从启动算起。<br>`client_versions`：`{ items: [{ kind, version, count }], other }`，此刻在线的永久连接按（设备类型，自报的版本）计数，最多的 20 组按数量从多到少，其余合成 `other`（连接数）；版本号是客户端自己报的，截到 32 个字符，只用来看升级进度。<br>`config`：生效配置里不敏感的部分——`login_methods`（同 `/api/config`）、`quota_defaults?`（只在 `multi`：`{ devices, daemons, connections, daily_pairings }`，`daily_pairings` 关掉时是 `null`）、`preview_enabled`、`support_email_set`、`admin_emails?`（只在 `multi`：`ANYCON_ADMIN_EMAILS` 的**个数**）、`audit_retention_days`（90）、`sample_retention_days`（30）、`metrics_enabled`。<br>整个响应**只有数量和不敏感的配置**：没有账号 id、设备 id、IP、邮箱地址和任何 secret。库查不到时 `database.ok` 是 `false`，其余几组也要查库，整个请求 `500` |
| `GET /api/admin/accounts` | 账号列表（只读元数据）：`{ id, display_name, email?, is_admin, admin_by_config, created_at_ms, suspended_at_ms?, devices, last_seen_ms?, online }`。`is_admin` 是有效值；`admin_by_config` 为真表示这个账号是靠 `ANYCON_ADMIN_EMAILS` 当上的（要取消只能改配置）；`suspended_at_ms` 只在账号被停用时出现（§ 2.7）；`devices` 是未吊销的设备数；`last_seen_ms` 是任一设备最近一次被看到的时间（`accounts.last_seen_ms`，§ 8），从没被看到过就不出现；`online` 是此刻有没有永久连接在线（来自路由表）。分页见 § 2.5，响应头 `X-Total-Count` 是符合当前过滤条件的账号数（和游标、`limit` 无关）。<br>**过滤**，可以同时给，空的当没给，认不出的取值 `400 bad_request`：`?q=`：显示名或邮箱包含它，或者**正好**等于账号 id；首尾空白去掉，超过 200 个字符 `400 bad_request`。`?status=active\|suspended`。`?role=admin`：有效管理员（库里的标记，或 `multi` 里邮箱在 `ANYCON_ADMIN_EMAILS` 里，和授权同一条规则）。`?quota=custom`：有单独配额（§ 7.1；`single` 里也接受，单独配额在库里保留）。`?online=1`：此刻有永久连接在线（在线账号的集合每个请求从路由表取一次，作为参数交给 SQL）。<br>**排序**：`?sort=created\|last_seen`、`?order=asc\|desc`，缺省 `created` + `desc`（最新注册的在前）；同值按账号 id（字节序）排。游标带着排序方式和方向，换了排序或方向再用旧游标 `400 bad_request`。<br>过滤、排序、计数和分页都在 SQL 里做（`LIKE … ESCAPE`，`q` 里的 `%`、`_` 当字面字符），不把账号表读进内存。**只有 ASCII 字母不区分大小写**，两个存储后端一样（SQLite 的 `lower()` 只折叠 ASCII；Postgres 的 `lower()` 会随数据库的 locale 折叠非 ASCII 字符，所以那边用 `translate()` 只把 `A`–`Z` 换成 `a`–`z`；邮箱存的本来就是小写）：显示名里的非 ASCII 字符（`É`、`ü`）要大小写完全一致才命中，管理员搜索可以接受这个限制 |
| `GET /api/admin/lookup?q=` | 跳转：`q`（去掉首尾空白）**正好**等于一个账号 id、一个设备 id（包括已吊销的）或一个账号的邮箱（规范化后比较）时，回 `{ account_id, matched: "account" \| "device" \| "email" }`，按这个顺序找；都不是 `404 not_found`。不做子串匹配（那是账号列表的 `q`）。`q` 空着或超过 200 个字符 `400 bad_request` |
| `GET /api/admin/accounts/:id` | 账号详情（只读元数据）：`{ account, login_methods, devices, browser_sessions, quota? }`。`account` 是列表的那一行，被停用时多 `suspended_by?`（操作者的账号 id）和 `suspend_note?`（管理员写的备注）。`login_methods` 只有种类，含义同 `GET /api/me`。`devices` 是未吊销的设备，`{ id, name, kind, platform, origin?, created_at_ms, last_seen_ms?, online, version? }`，`version` 只在设备此刻在线时有（来自它这条连接的 `client`，库里不存）；**不含** IP 前缀（§ 5）。`browser_sessions` 是未过期的浏览器会话的**个数**，不给 UA 和 IP 前缀。`quota` 只在 `multi` 里有：`GET /api/quota` 的八项（上限是这个账号生效的值）加 `override: { devices, daemons, connections, daily_pairings }`（单独设的值，没设的项是 `null`，§ 7.1）。不存在 `404 not_found` |
| `POST /api/admin/accounts/:id/admin` · `DELETE` | 授予 / 取消库里的管理员标记，回更新后的账号行（`200`）。幂等：已经是（不是）管理员也 `200`。标记真的变了才写审计 `admin_granted` / `admin_revoked`（`account_id` = 目标账号，`detail.by` = 操作者的账号 id）。错误：目标是自己 `400 cannot_modify_self`；取消的是靠 `ANYCON_ADMIN_EMAILS` 当上的管理员 `409 admin_by_config`（`DELETE` 只清库里的标记，改变不了配置）；取消 `single` 的 bootstrap 管理员 `409 bootstrap_admin`；授予给被停用的账号 `409 account_suspended`；目标不存在 `404 not_found` |
| `POST /api/admin/accounts/:id/suspend` · `DELETE` | 停用 / 恢复账号（§ 2.7），回更新后的账号行（`200`，带停用的三个字段）。`POST { note? }`：`note` 是给管理员看的备注，去掉首尾空白，空的当没有，超过 500 个字符 `400 bad_request`；已经停用的账号再 `POST` 只替换备注。`DELETE` 幂等。状态真的变了才写审计 `account_suspended` / `account_unsuspended`（`detail.by`），备注不进审计。错误：目标是自己 `400 cannot_modify_self`；目标是有效管理员 `409 target_is_admin`（库里的管理员先取消再停用，`ANYCON_ADMIN_EMAILS` 里的要改配置；bootstrap 管理员也是管理员）；不存在 `404 not_found`。两种模式都有 |
| `PUT /api/admin/accounts/:id/quota` · `DELETE` | 单独配额（§ 7.1），仅 `multi`（`single` 里 `404 not_found`）。`PUT { devices, daemons, connections, daily_pairings }`：每一项是 1–10000 的整数，或 `null` / 不写（用 `ANYCON_QUOTA_*` 的值）；整体替换，不逐项合并；超出范围或不是整数 `400 bad_request`。`DELETE` 全部恢复默认。都回详情里的 `quota`（`200`）。改了之后给这个账号在线的永久连接发 `quota_update`；调低不断开已有的设备和连接。审计 `quota_changed`（`detail.by`、`detail.limits` 是改完的四项）。可以给自己设。不存在 `404 not_found` |
| `DELETE /api/admin/accounts/:id/sessions` | 删掉这个账号的全部浏览器会话，并以 `4005` 关掉带它登录 cookie 的临时连接；设备不受影响。`204`。审计 `sessions_revoked`（`detail.by`、`detail.count`）。错误：目标是自己 `400 cannot_modify_self`（自己的会话在 `/api/me/sessions` 管）；不存在 `404 not_found` |
| `DELETE /api/admin/accounts/:id/devices/:device_id` | 吊销这个账号的一台设备，和 `DELETE /api/devices/:id` 同一条路径（§ 5），`204`。审计照旧 `device_revoked`，`detail.by` 是操作者。错误：目标账号是自己 `400 cannot_modify_self`；设备不属于这个账号或已经吊销 `404 not_found` |
| `DELETE /api/admin/accounts/:id` | 删账号，`204`。过程同 `DELETE /api/me`（§ 2.6），审计里 `detail.by = admin`。错误：目标是自己 `400 cannot_modify_self`（自己删走 `DELETE /api/me`）；`single` 的 bootstrap 管理员 `409 bootstrap_admin`；不存在 `404 not_found`。被停用的账号也能删 |
| `GET /api/admin/audit` | hub 侧审计：登录、账号创建 / 删除 / 停用、身份关联、管理员授予、配额修改、设备增删、吊销、配对（只有元数据，见 § 9）。每行 `{ id, ts_ms, event, account_id, device_id, actor_id?, ip_prefix, user_agent, detail }`，`actor_id` 只在管理员发起的操作上有（§ 9）。最新的在前，分页见 § 2.5（游标是上一页最后一行的 id）。过滤都是正好相等，可以同时给，空的当没给：`?account=<账号 id>`；`?event=<事件名>[,<事件名>…]`（§ 9 的名字，逗号分隔，最多 20 个，重复的去掉）；`?device=<设备 id>`；`?actor=<账号 id>`（`actor_id` 等于它）；`?by_admin=1`（`actor_id` 非空）；`?from=` / `?to=`（毫秒时间戳，含 `from`、不含 `to`）。单个值超过 200 个字符、事件名多于 20 个、`from` / `to` 不是非负整数、`by_admin` 不是 `1` 都是 `400 bad_request` |
| `GET /api/admin/series?range=24h\|7d\|30d` | 趋势（§ 11 的采样）：`{ step_ms, points }`。`range` 缺省 `24h`，别的值 `400 bad_request`。`24h` 是原始的采样行（`step_ms` 是 300000）；`7d` 合成 1 小时一点、`30d` 合成 4 小时一点（桶按 Unix 纪元对齐，点的 `ts_ms` 是桶的起点）：在线计数和总数取桶里的最大值，计数器的增量求和。没有数据的桶（hub 停着的时段）不出现。按 `ts_ms` 升序。每个点是 `hub_samples` 的一行（§ 8）：`ts_ms`、`online_accounts`、`online_devices`、`online_daemons`、`online_clients`、`connections`、`previews`、`accounts`、`devices`，加十二个计数器在这一段里的增量（同 `counters` 的名字） |

### 2.5 错误格式与通用约定

```json
{ "error": { "code": "invite_required", "message": "…", "retry_after": 30 } }
```

- `code` 是稳定的 snake_case 枚举，客户端据此做 i18n；`message` 是英文调试信息
- 限速返回 `429` + `Retry-After`
- **移除登录方式要串行**：解绑邮箱、解除 OAuth 身份、删登录 token 都是「检查还剩别的登录方式 → 删」，不是一条 SQL。这三个操作共用一把按账号的锁，并且**在锁里重新读账号**、重新算 `login_methods` 再判断——不用请求开始时取的账号快照（别的请求可能刚把邮箱解绑了）。并发的两次移除不会各自以为对方还在，账号至少留一种登录方式。锁是进程内的（hub 只跑单实例）
- 账号管理相关的错误码：`reauth_required`（403，删账号要求最近登录过）、`bootstrap_admin`（409）、`cannot_modify_self`（400）、`admin_by_config`（409）、`last_login_method`（409，解绑邮箱、解除身份或删登录 token 会让账号没有登录方式）、`email_taken`（409）、`account_suspended`（403：被停用的账号登录、用设备 token 调接口；409：给被停用的账号授予管理员）、`target_is_admin`（409，停用管理员）。OAuth 的失败不是 JSON，是带 `oauth_error` 的重定向（§ 2.2.1）
- 可能很长的列表支持 `?limit=&cursor=`（keyset 分页，不做 offset 分页）：`/api/invites`（仅 `single`）、`/api/admin/audit`、`/api/admin/accounts`（带过滤时也一样；游标带着排序方式，换了排序再用 → 400；另有 `X-Total-Count` 响应头，是符合过滤条件的总数）。`limit` 缺省 100，夹在 1–500（不是数字 → 400）；响应体仍是裸数组，下一页的游标（不透明字符串）在 `X-Next-Cursor` 响应头里，没有下一页就没有这个头；带着它原样传回 `?cursor=` 取下一页，格式不对的游标 → 400。`/api/devices`、`/api/me/sessions`、`/api/me/tokens` 是每账号的小集合，不分页
- 不开 CORS。Web UI 同源；SDK 不走 HTTP API，只走 WebSocket。CLI 只有一个例外：账号内接入（§ 4.1）时临时调 `/auth/email/send` · `/auth/email/verify`（`single` 模式也可以 `/auth/token`），拿到的 session cookie 只放在内存里、只用于那一次 WebSocket 升级，结束就 `/auth/logout`（[ADR-36](../decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)）。它和浏览器一样要带 `X-Anycon: 1`。CLI 已经是这个 hub 上的设备时连这次临时登录都省了：列账号里的节点（`GET /api/devices`）带设备 token 就行（§ 2.3）

### 2.6 账号删除

`DELETE /api/me`（自己删）和 `DELETE /api/admin/accounts/:id`（管理员删）走同一条路径，两种模式都有。能不能删的判断见 § 2.3 / § 2.4；通过之后：

1. **库里，一个事务**：
   - 外键级联删除：设备（**物理删除**，不像吊销那样保留记录）、配对、登录 token、浏览器会话、邮箱验证码（绑定码）、推送订阅、通知偏好、OAuth 身份和授权 state、预览 label 和令牌，以及它创建的邀请
   - 显式删除级联覆盖不到的：它的审计行（`hub_audit` 里 `account_id` 是它、或 `device_id` 是它名下设备的行，审计表没有外键）；它**兑换过**的邀请（`invites.used_by` 的外键是 `SET NULL`，留着的话这张邀请会变回「未使用」，没过期就能再被用一次）；以它的邮箱发出的登录码（登录码按邮箱存、不带账号，不会级联）
   - 最后写入唯一留下的一行审计 `account_deleted`：`account_id` 是被删的账号，`detail.by` 是 `self` 或 `admin`，没有 IP 和 UA
2. **内存里，库提交之后**：中止这个账号设备上进行中的配对撮合和接入会话，把账号的每一条连接——永久连接、带它登录 cookie 的临时连接、预览连接——以 `4004 revoked` 关闭。先删库再关连接：关闭到删库之间想重连的设备，token 已经查不到了

Webhook 登记随账号删除。已分配的透传主机名摘要和原账号与节点组合的摘要永久保留，用来防止把域名转给其他节点。会话历史在节点上，删除账号不影响它们。节点要接入别的账号或 hub 得重新配对。日志只记谁发起的（`self` / `admin`）和规模（设备数、连接数），不记账号 id。取舍见 [ADR-40](../decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)。

### 2.7 账号停用

`POST /api/admin/accounts/:id/suspend` 停用，`DELETE` 恢复（§ 2.4），两种模式都有。停用可以恢复：账号的设备、配对、身份、审计原样保留，设备不吊销、照旧计入配额（§ 7.1），恢复之后设备凭原来的 token 重新上线，不用重新配对。取舍见 [ADR-67](../decisions.md#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)。

停用的过程，先库后内存（和 § 2.6 同一个顺序）：

1. **库里，一个事务**：`accounts` 写上 `suspended_at_ms`、`suspended_by`、`suspend_note`；删掉这个账号的全部浏览器会话和预览令牌（预览 label 的绑定留着）
2. **内存里，库提交之后**：把账号记进 hub 内存里的「被停用账号」集合，再删一遍它的浏览器会话（兜住库提交到集合更新之间完成的登录：之后的登录都建不出会话）；中止它的设备上进行中的配对撮合和接入会话；以 `4006 suspended` 关掉它的每一条连接（永久连接、带它登录 cookie 的临时连接、预览连接）。集合和路由表在同一把锁里：登记连接时（§ 3.1）在这把锁里查它，所以停用之前登记上的连接一定被这一步关掉，之后的登记一定被拒绝

停用期间：

- 登录：凭据对了也回 `403 account_suspended`，OAuth 是 `oauth_error=account_suspended`（§ 2.2）；cookie 查不到会话
- 设备：认证回 `auth_fail { suspended }`，以 `4006` 关闭（§ 3.1）；预览令牌认证也一样。设备 token 调 HTTP 接口回 `403 account_suspended`（§ 2.3）
- 管理：不能被授予管理员（`409 account_suspended`）；可以被管理员删除（§ 2.6）。账号自己登录不进来，删不了自己
- 账号先被停用、它的邮箱后来才写进 `ANYCON_ADMIN_EMAILS` 的，仍然是停用的：停用优先于管理员身份，要先恢复

恢复：清掉三个字段，从内存的集合里去掉。设备在下一次重连时上线（daemon 遇到 `suspended` 隔 10 分钟再试，[daemon.md § 15](daemon.md)）；浏览器要重新登录。审计 `account_unsuspended`。

hub 启动时从库里读出被停用的账号，填进内存的集合（hub 只跑单实例，[deploy.md § 1](../deploy.md#1-边界)）。日志只记停用 / 恢复这件事和关掉了几条连接，不记账号 id 和备注。

## 3. WebSocket 表面 `/v1/ws`

协议帧格式见 [protocol.md § 2–3](../protocol.md#2-传输)。这里是 hub 侧的行为规则。

### 3.1 连接生命周期

| 阶段 | 规则 |
|---|---|
| 升级 | 校验 `Origin`（`ANYCON_PUBLIC_URL`、自身 Host、私有网段 http 自动放行）。失败 `403` |
| 认证 | 第一帧必须是 `control.auth { device_token, protocol_version }`，5 秒内未收到则关闭。token 查哈希：当前 token，或轮换之后 60 秒宽限内的上一个 token 都认（§ 5）；设备被吊销则 `auth_fail { reason: revoked }`（新旧 token 都是）；设备所在的账号被停用则 `auth_fail { reason: suspended }`（§ 2.7，预览令牌也一样；登记进路由表的那一刻在同一把锁里再查一次）；`multi` 里账号的在线连接数已到上限则 `auth_fail { reason: quota }`（§ 7.1） |
| 单连接 | 一个设备同时只允许一条连接。新连接认证成功后旧连接收到 close code `4001 superseded`。手机切网时常见。顶掉自己的旧连接不算新增一条在线连接（§ 7.1） |
| 上线通知 | 认证成功后，hub 向该设备发 `auth_ok { device_id, server_time_ms, peers_online, quota?, ping }`（`ping` 对设备连接（永久和临时）为 `true`，告诉客户端这条连接会得到 `ping` 的回应；预览连接不处理控制消息，没有这个字段；`peers_online` 是此刻在线的配对设备列表；`quota` 只在 `multi` 里对永久连接带，是账号的设备数 / daemon 数 / 在线连接数和各自的上限，`single`、临时连接和预览连接没有，§ 7.1），并向这些**在线的配对设备**发 `peer_online`。认证和配对完成时的 `peer_online` 都在路由表写锁内与下线通知定序；配对完成时先更新双方对端缓存，再给双方发 `pair_done`，只有对方此刻仍是路由表登记的那条连接才发 `peer_online`。`multi` 里账号的设备数、daemon 数或在线连接数变了，hub 再向该账号此刻在线的其他永久连接发 `quota_update` |
| 心跳 | hub 每 30 秒 ping；90 秒无 pong 断开。设备侧不需要自己发心跳，但可以靠这些 ping 判断连接是否还活着：daemon 75 秒收不到任何帧就断开重连（daemon.md § 15） |
| 在线期间 | 永久连接（带设备 token 认证的，或配对 / 接入后原地升级的）一直连着时，hub 每 10 分钟（`Timing::device_seen_refresh`，没有对应的环境变量，测试里调短）把此刻所有永久连接的 `last_seen` 和 `last_ip_prefix` 一批写进库（按设备 id 排序分块，每块一个事务；在后台任务里写，不挡任何连接的读循环；上一轮没写完就跳过这一轮）。所以「`last_seen` 在最近 15 分钟内」约等于「此刻在线或刚下线」，连了几天的设备也不会显得很久没出现。临时连接和预览连接不是设备，不写 |
| 连接探测 | 认证之后，设备（永久连接和临时连接）发 `control.ping { id }`，hub 在同一条连接上回 `control.pong { id }`，`id` 原样回显，没有别的状态、不记日志。浏览器发不了 WebSocket ping，Web 客户端靠它在不经过任何节点的情况下确认到 hub 的连接还活着。`ping` 和其它控制消息一样先计入每连接的限速；预览连接不处理控制消息；控制队列满时 `pong` 被丢（连接照常按「满持续 30 秒」断开的规则处理）。`auth_ok.ping` 告诉客户端这个 hub 支持它，旧 hub 没有这个字段，客户端也就不发 |
| 下线 | 连接从路由表移除时，在同一把写锁内向在线配对设备发 `peer_offline`，先于断线后的 `last_seen` 写库；立即重连时，对端先收到 `peer_offline` 再收到 `peer_online`，新连接顶掉旧连接仍只发 `peer_online`。认证成功后（后台）和断线后各写一次 `last_seen`，同时写 `last_ip_prefix`（这条连接的对端 IP 的前缀，§ 5）。已吊销的设备不再写，留着吊销前的值 |
| 关停 | hub 优雅关停时先发 close code `4002 restarting`，客户端据此用短退避（1–3 秒抖动）重连，而不是指数退避 |

close code 全表（`auth_fail` 总是先于 close 发出）：

| code | 含义 | 客户端该做什么 |
|---|---|---|
| `4001 superseded` | 同一设备的新连接顶掉了这一条 | 别无脑重连抢回来；退避并提示「另一个实例在用这个设备身份」（daemon ≥ 30 秒；web 显示「在此标签页使用」） |
| `4002 restarting` | hub 重启 / 关停 | 1–3 秒抖动后重连 |
| `4003 slow_consumer` | 发送缓冲持续满 30 秒；或一条 `backpressure` 回执进不了它的控制消息队列（它不读 socket，再留着顺序就乱了） | 正常退避重连，重连后按 `seq` 补事件 |
| `4004 revoked` | 设备已被吊销 | token 作废，停止重连，提示重新配对 |
| `4005 auth_timeout` | 5 秒内没发 `auth`，或第一帧不是 `auth`（先收到 `auth_fail { protocol }`）；或者无身份的**临时连接**存活超过 10 分钟；或者管理员踢掉了这个账号的浏览器会话，带着它登录 cookie 的临时连接被关掉（§ 2.4） | 客户端 bug / 配对没完成，不要自动重连；重新发起配对 |
| `4006 suspended` | 账号被停用（§ 2.7）：认证时先收到 `auth_fail { suspended }`；已经在线的连接在停用那一刻直接收到这个关闭码 | **不清凭据**，停止自动重连或长退避（daemon 10 分钟），提示「账号已被这个 hub 的运营者停用」。恢复后凭原来的 token 重连即可 |
| `1008 policy` | 其余认证失败（`auth_fail { invalid \| version \| quota }`）；「一直被限速退回、期间没有任何信封被转发」持续 10 秒以上；或同一目标上被退回未放行的 `seq` 超过 4096 个（发送方不守规则） | `invalid` / `version` 是终态；`quota` 是账号的在线连接数满了（daemon 退避 60 秒再试，Web UI 停止重连并提示去看配额）；限速则退避 |
| `1011 internal` | hub 内部错误 | 指数退避重连 |

升级阶段（还没成为 WebSocket）的 HTTP 错误：`403 origin_not_allowed`、`429` + `Retry-After`（`/v1/ws` 每 IP 每分钟 30 次）、`503`（正在关停）。

### 3.2 转发规则

`data` / `handshake` / `notify` 信封只在满足**全部**条件时转发：

1. `from` 等于当前连接的设备 id（防伪造）
2. `(from, to)` 在 `pairings` 表中，或处于一次进行中的配对撮合 / 接入会话（仅 `handshake`，§ 4 / § 4.1）
3. 信封大小不超过 `ANYCON_MAX_ENVELOPE_BYTES`（默认 256 KiB，最小 205824 字节 ≈ 201 KiB，即一个最坏情况的满片分片信封；更小的值 hub 拒绝启动）。这个上限是防御性的；一条 RPC 消息比它大没关系，**发送方在传输层分片**（≤ 200 KiB / 片，[ADR-30](../decisions.md#adr-30-内层分片与大小上限)），hub 只看到若干个正常大小的 `data` 信封

条件 1、2 或 3 不满足时不是静默丢弃，而是给发送方（含临时连接）回 `control.dropped { seq, reason }`：超过 `ANYCON_MAX_ENVELOPE_BYTES` → `too_large`（说明发送方没有分片，是客户端 bug）；`from` 不符或 `(from, to)` 未配对 → `not_paired`。`DropReason` 里还有 `rate_limited`，hub 不发它：速率超限走 § 3.3 的退回路径，不丢。`kind = control` 的超大帧、格式错误的帧、版本不对的帧不回执。超过上限 2 倍的 WebSocket 帧在协议层直接断开连接（`max(2 × 上限, 64 KiB)`）。**满足全部条件的信封只有两种结局：转发，或退回 `backpressure`（§ 3.3）。hub 从不静默丢弃已配对双方之间的 `data` / `notify`**——Noise 的 nonce 是顺序的，丢一封就是整条传输失步。`backpressure` 回执本身进不了发送方的控制消息队列时（它不读 socket），hub 立即以 `4003` 断开它，否则它不知道有信封被退回、顺序会乱。

目标离线时按 [protocol.md § 7](../protocol.md#7-对端离线) 处理：回 `undeliverable { to, seq }`，或入队（队列开启时）。

### 3.3 背压

每条连接一个有界发送缓冲（默认 4 MiB）。缓冲满说明接收方太慢（手机弱网），hub **不无限缓存**：

- `data` / `notify` 信封进不了目标缓冲时，向发送方回 `control.backpressure { to, seq }`，并对这对 `(发送连接, to)` **粘住**：维护一个被退回 `seq` 的有序集合，集合非空时只放行等于集合最小值的 `seq`（成功就移除），其它一律退回（每封都回 `backpressure`）并加入集合；集合超过 4096 项就以 `1008` 断开发送方（第 4097 个不入集合、不回执）。这样顺序保证不依赖发送方是否收齐了回执——回执晚到、发送方先重发了后面的 `seq`，hub 也只是再退回一次（[protocol.md § 3.1](../protocol.md#31-消息大小)）。`handshake` 信封不参与粘住（缓冲满或超速时同样退回 `backpressure`，但不加入集合也不受集合影响；发送方应按 `retry_after_ms` 延后再握手）；任一方向成功转发的 `handshake`、发送连接结束、目标断开 / 被新连接顶掉 / 吊销都清掉这对设备两个方向的粘住状态（传输重置后发送方不会再重发旧信封）。粘住状态按发送**连接**记，同一设备的新旧连接互不干扰。没有时间兜底：既不重发也不握手的发送方会一直被退回，直到它断开
- 速率超限（§ 3.4）走同一条退回路径，不丢
- daemon 侧对慢客户端的处理见 [daemon.md § 12](daemon.md#12-多客户端)
- 缓冲持续满 30 秒：断开慢连接，close code `4003 slow_consumer`
- **控制消息也计入这个缓冲**（`auth_ok`、`peer_online`、各种回执），另有独立的控制消息上限（数据上限的 1/16，夹在 64–256 KiB 之间），超过就丢并开始计「满」。一个不读 socket 的连接即使只收控制消息，缓冲也会持续满并被 `4003` 断开，hub 内存因此有界（上界约数据上限 + 控制上限）
- `dropped`、`rate_limited` 和超限的 `pair_failed { rate_limited }` / `enroll_failed { rate_limited }`、对不存在会话的 `enroll_cancel` 回的 `enroll_failed { not_found }` 共用一个预算，每连接每秒最多一条，其余丢弃；`undeliverable` / `backpressure` 不限频（客户端靠它们给每个 `seq` 判结果）

### 3.4 速率

每条连接的信封速率上限默认 500/秒；入站字节预算按连接种类：客户端连接（web / cli / sdk、临时连接）默认 10 MiB/分钟（`ANYCON_RATE_CLIENT_BYTES_PER_MIN`），daemon 连接默认 100 MiB/分钟（`ANYCON_RATE_DAEMON_BYTES_PER_MIN`）——daemon 是它所有客户端的汇聚点，一次历史补齐或几台设备同时 watch 就能超过 10 MiB。预算是令牌桶（容量 = 每分钟字节数，匀速补充，只在转发成功后扣额度，被退回的信封不占额度），不是固定 60 秒窗口。超限的 `data` / `notify` / `handshake` **不丢**：按 § 3.3 退回 `backpressure`（`data` / `notify` 还会粘住），另外每秒至多一条 `control.rate_limited { retry_after_ms }` 告诉发送方停多久（夹在 100 ms–30 s，默认预算下一般 1–2 秒；语义是整条连接暂停）。`1008` 的判定是「一直被限速退回、期间没有任何信封被转发」持续 10 秒——老老实实按提示暂停再重发的发送方不会被断，只会被匀速限流；缓冲满造成的退回不计入。控制消息超过自己的上限仍然是丢弃（§ 3.3）。**回执限频**：`rate_limited`、`dropped` 和超限的 `pair_failed { rate_limited }` / `enroll_failed { rate_limited }`、对不存在会话的 `enroll_cancel` 回的 `enroll_failed { not_found }` 共用一个预算，每连接每秒至多一条，不会因为对方狂发而反过来灌满它的发送缓冲；`undeliverable` / `backpressure` 不限频（见 § 3.3）。

## 4. 配对撮合

[protocol.md § 4.1](../protocol.md#41-配对流程) 给了消息序列，这里是 hub 侧的约束：

| 项 | 规则 |
|---|---|
| 短码 | **hub 看不到短码**。daemon 本地生成（默认 16 位，字母表去掉 `0 O 1 I L`，约 79 bit；`--short` 8 位，约 40 bit），两端各自发 `match_id`（短码经 Argon2id 派生的前 8 字节，16 hex）来撮合，PSK 是同一次派生的后 32 字节。hub 不记录、不落库、不写日志 `match_id`（它是短码的函数，记下来就等于给离线穷举留了线索）。hub 没有生成短码的代码，`pair_begin` 只带 `match_id`，登记成功回 `pair_registered { expires_at_ms }` |
| 有效期 | 5 分钟。只存在内存里，hub 重启即作废 |
| 唯一性 | 一个 daemon 同时只有一个有效短码，再次 `pair_begin` 作废前一个 |
| 错误尝试 | `pair_join` 的 match_id 对不上就 `pair_failed { not_found }`；按 IP 限速 `pair_join`：10 次 / 分钟 |
| 一次性 | `pair_matched` 后短码立即失效，第三方再 join 得到 `pair_failed { reason: not_found }` |
| 临时连接 | 没有身份的临时连接最长存活 10 分钟（到点 `4005`），一条临时连接一生最多发 3 次 `pair_begin`，第 4 次起 `pair_failed { rate_limited }`。`match_id` 必须是 16 个 hex 字符（大小写不敏感，统一成小写），格式不对的 `pair_begin` 回 `pair_failed { not_found }` 且不登记（不会让对方超时）。同一个 `match_id` 从新连接重新登记会顶掉旧连接的登记（同一个短码重试安全）。内存里只存 `blake2s(进程内随机盐 ‖ match_id)`，不存 `match_id` 原文 |
| 握手超时 | matched 后 60 秒内双方未 `pair_confirm` 则撮合作废，通知双方 |
| `pair_done` 不是终点 | hub 发出 `pair_done` 只代表 hub 这边的配对关系已建立。新设备要等 daemon 经加密传输发来的 `pair.ack` 才落盘，所以一个伪造 `pair_done` 的 hub 骗不了客户端（[protocol.md § 4.1](../protocol.md#41-配对流程)）。hub 不参与也看不到 `pair.ack` |
| 残余风险 | hub 不知道短码，但拿到了 `match_id`：恶意 hub 可以离线穷举短码直到 `match_id` 对上，猜中就能对这次配对做中间人。Argon2id 让每次猜测约 0.1 s + 64 MiB，8 位短码（2^40）要数年 GPU 量级，16 位（2^79）不可行；经不信任的 hub 配对不要用 `--short`。在线猜测受 `pair_join` 限速、短码一次性和 5 分钟 TTL 约束（[ADR-29](../decisions.md#adr-29-短码不经过-hub)） |
| 确认 | 两边都发 `pair_confirm` 后 hub 才写 `pairings`、签发新设备的 device token、创建设备记录。只有一边确认视为失败 |
| 配额（`multi`） | 配对要新建的设备（一边或两边是临时连接）在建设备记录的同一个写事务里检查设备数和 daemon 数，超限 → 双方 `pair_failed { quota }`，一台都不建、不写 `pairings`（一次配对建两台设备时整体成功或整体失败）。两台已有设备重新配对不建设备，不检查。每日配对次数：**每个成功的撮合恰好记一次**。`pair_begin` 在账号已知时检查并记一次，超限 `pair_failed { quota }` 且不登记，撮合表记住这条登记已经记过账；`pair_join` 加入前先检查（名额用完的账号不能再加入），撮合成立之前如果 host 的登记没记过账（host 是第一次启动、还没有账号的 daemon），才对加入方的账号检查并记一次——这一步和别的请求竞争到额度刚好用完时回 `pair_failed { quota }`，此时撮合还没建立、登记原样留着，没有要撤销的东西。输错的短码撮合不成，什么都不记。没有账号的临时连接自己发起时不记，名额由配对它的那个账号出（所以同一个账号不能靠不停配对新 daemon 绕过每日上限）。见 § 7.1 |
| 配对链接 | `${hub.url}/pair#code=<短码>`，由 **daemon** 按自己配置的 `hub.url` 生成（hub 不生成）。短码在 fragment 里，浏览器不会把它发给 hub，不会出现在 hub 或反代的请求日志里。`anycon pair --qr` 和 Web 的「添加设备」把它渲染成二维码 |
| 跨账号 | v0.1 配对双方必须属于同一账号，两边已经各属于不同账号 → `pair_failed { forbidden }`。新设备（还没有账号归属）在 `pair_join` 时携带当前 web 登录态的 cookie（Web）或空（CLI / SDK）；空的情况下新设备归入 daemon 所属的账号。这意味着 CLI / SDK 不需要登录，和 [architecture.md § 3.1](../architecture.md#31-登录方式) 一致 |
| daemon 首次身份 | daemon 第一次连接没有 token，以 `kind = daemon` 的临时连接发 `pair_begin`（其他 kind 的临时连接不行）。配对完成时 hub 给它建设备记录、签发 token、原地升级连接，账号取自 joiner（web cookie 或已认证设备）；双方都没账号则 `pair_failed { forbidden }`，不写库 |

### 4.1 接入撮合

[ADR-36](../decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)，消息序列见 [protocol.md § 4.4](../protocol.md#44-账号内接入)。已登录账号的设备不需要短码，直接请求接入本账号的某台 daemon。**能不能接入由 daemon 验证**（扫码密钥、接入码、节点口令都不经过 hub）；hub 这一层只确认归属和防滥用：

| 项 | 规则 |
|---|---|
| 谁能发 `enroll_begin` | 本账号的正式设备，或升级请求带本账号登录态（web session cookie）的临时连接。都没有 → `enroll_failed { forbidden }`。临时连接的 `kind` 不限，但 `daemon` 不能发 |
| 目标 | `node` 必须是本账号未吊销的 `daemon` 设备，否则 `not_found`（不区分「不存在」和「不是你的」）；不在线 → `offline`。发起方已经和它配对过也放行（比如这台设备丢了本地的节点记录），收尾规则和重新配对一样 |
| `enroll_id` | 随机 128 bit，hub 分配，不是秘密；发给双方（`enroll_started` / `enroll_request`），之后双方之间的 `handshake` 信封按它放行 |
| 并发 | 每台 daemon 同时最多 3 个进行中的接入会话，多出来 `busy`；每条连接同时最多 1 个 |
| 有效期 | 5 分钟。到点没走到 `pair_done` → 双方 `enroll_failed { timeout }`。只在内存里，hub 重启即作废 |
| 结束 | 任一方 `enroll_cancel` → 另一方 `enroll_failed { cancelled }`；任一方断线 → 另一方 `peer_gone` |
| 收尾 | 和 § 4 一样：两边 `pair_confirm` 后 hub 才写 `pairings`；发起方是临时连接时，建设备记录、签发 device token、原地升级连接，账号就是它登录的那个账号；`pair_done` 之后的 `pair.ack` hub 看不到 |
| 限速 | `enroll_begin` 10 次 / 分钟 / IP、30 次 / 小时 / 账号，并计入每日配对与接入配额（`multi`：检查并记一次，超限 `enroll_failed { quota }`，§ 7.1）；收尾建设备时设备数 / daemon 数超限同样 `enroll_failed { quota }`。**这些只防滥用，不是安全边界**：hub 本身可能就是攻击者，在线猜测的次数由 daemon 限（[daemon.md § 15.1](daemon.md#151-账号内接入)） |
| 不记录 | `handshake` 体（含 `EnrollHello` 里新设备自报的提示信息），和配对一样。`enroll_id` 可以出现在 debug 日志里 |

## 5. 设备与设备 token

```
device
  id            随机 128 bit，对外的 DeviceId
  account_id
  kind          daemon | web | cli | sdk | twin
  name          客户端提供，可改。Web 默认 "Chrome · macOS · hub.anycon.ai"
  platform      客户端自报：os、arch、客户端版本
  origin        仅 web：该浏览器访问 hub 的 origin（区分局域网/公网两份）
  token_hash    当前 device token 的 blake2 哈希
  prev_token_hash · prev_token_expires_at   轮换之前的那个 token 的哈希和它的宽限截止时间（没轮换过是空）
  token_rotated_at                          上一次轮换的时间（没轮换过是空）
  created_at · last_seen_at · revoked_at
  last_ip_prefix  最近一次被看到（写 last_seen_at）时那条连接的对端 IP 前缀：IPv4 /24、IPv6 /48，
                  和 web_sessions、hub_audit 的 ip_prefix 同一格式，不存完整 IP；每次覆盖，只有最近一次，不是历史
```

- **`twin` 种类**（[daemon.md § 27](daemon.md#27-twin-连接)，ADR-56）：另一个节点的 Twin，一个节点一台、一条 hub 连接，不论它连了几个节点。hub 对它没有任何特别的规则：短码配对（作为 joiner，新设备归入 host 所在的账号）、认证、路由、吊销、设备列表（`kind = twin`）都和别的设备一样；`multi` 模式下它占账号的设备数和连接数（不占 daemon 数）。设备表的 `kind` 是不带约束的文本列，不需要新的迁移。hub 在认证时拒绝它不认识的 `kind`（更新的客户端自报的新种类）：`auth_fail { protocol }`，所以库里不会有不认识的种类。**限制设备能做什么的是被使用的 daemon，不是 hub**：hub 不解析内层方法，不知道哪些方法在白名单里。hub 多看到的元数据是「这台 Twin 设备和这个节点配了对」，以及两者之间流量的大小和时间
- device token 是 32 字节随机数（64 位小写 hex），配对确认时签发，只传一次；客户端存在自己的配置目录 / IndexedDB。hub 只存哈希
- **轮换**：`control.rotate_token`（设备→hub，没有字段）→ hub 回 `token_rotated { device_token }`，旧 token 再保留 60 秒宽限。目的是缩短**泄露了的 token** 的有效期；客户端默认在 token 满 30 天后的下一次连接上发起（各客户端的策略和落盘方式见 [daemon.md § 15](daemon.md#15-连接与可靠性)、[cli.md § 2](cli.md#2-目录与配置)、[web.md § 6.4](web.md#64-连接状态机每个节点)、[sdk.md § 2](sdk.md#2-身份与配对)）。规则：
  - **谁能轮换**：带设备 token 认证的永久连接（daemon / web / cli / sdk 一视同仁），含配对 / 接入完成后原地升级成正式设备的连接。**而且这条连接认证用的必须是当前 token**（见下面「旧 token 不能用来接管设备」）。没有身份的临时连接和预览连接发的 `rotate_token` 一律忽略（不回复、不影响连接）
  - **做什么**：生成新 token，**一条 `UPDATE` 里**把新哈希写成当前 token、原来的当前 token 记为「上一个」并带 `now + 60 秒` 的截止时间、记下轮换时间；写成功才回 `token_rotated`。回执进不了连接的控制消息队列（对端不读 socket）时以 `4003` 断开它，不静默丢失。审计 `token_rotated`（设备 id、IP 前缀，不含任何 token，§ 9）
  - **认证**：token 的哈希等于当前 token，或者等于上一个 token 且没到截止时间，都认（WebSocket 的 `auth` 和接受设备 token 的 HTTP 接口一样）。只留**一个**「上一个」：连续轮换两次，最早的 token 立刻失效。宽限只管**新的认证**，已经建立的连接不受影响
  - **旧 token 不能用来接管设备**：认证只在连接建立时检查，宽限期里用上一个 token 连上来的连接会活过宽限期。所以 hub 记着每条连接认证用的 token 的哈希（配对 / 接入后原地升级的连接，记的是升级时签发的那个 token），轮换只接受用**当前** token 认证的连接：条件和写入在同一条 `UPDATE` 里（`WHERE token_hash = <这条连接的哈希>`），并发的请求只有一个能成功。不是当前 token 的请求被忽略、不回复，hub 记一条不含 token 的 warn（同一条连接上只记第一次）。轮换成功后这条连接记的哈希换成新 token 的，开了几十天的长连接才能再轮换
  - **频率**：同一设备 1 分钟内最多轮换一次。上次轮换的时间记在库里，所以这是设备级的限制：不分连接、重启不丢。多余的请求被忽略、**不回复**，hub 记一条不含 token 的 warn（设备 id；同一条连接上只记第一次，之后降到 debug）
  - **吊销**：`revoked_at` 置位后，新旧 token 都不能再认证（回 `revoked`），也不能再轮换
  - **被别人抢先轮换的后果**：谁拿着当前有效的 token（泄露、旧备份）并抢在设备自己之前发了 `rotate_token`，新 token 归他，原持有者手里的 token 60 秒后失效（它下一次认证得到 `auth_fail { invalid }`，客户端提示需要重新配对）。这时要重新配对，并在设备列表里吊销原来的设备：在吊销之前，这个设备 id 和它的配对关系属于拿着新 token 的人。反过来，**旧** token 的持有者怎么都轮换不了：设备自己轮换之后，用旧 token（宽限内仍能连接）连上来的连接得不到新 token，哪怕过了 1 分钟、哪怕连接活过了宽限期，所以泄露的旧 token 最多在 60 秒宽限内能以这台设备的身份连 hub，之后就失效，抢不走设备。轮换不会让已经拿到**当前**有效 token 的人立刻失效，它限制的是泄露的 token 还能用多久
  - **已知限制：回执丢了又用旧 token 重连**：hub 写库成功之后才发 `token_rotated`。回执要是没送到客户端（连接在这之前断了），客户端手里还是旧 token，它在 60 秒宽限内用旧 token 重连能连上，但这条连接不是用当前 token 认证的，**不能再请求轮换**；宽限一过旧 token 就失效，这台设备只能重新配对（并吊销旧设备）。客户端的重发（75 秒后再发）在两种情形下有用：请求被当作「太频繁」忽略了，或者回执丢了而连接没断（hub 记着这条连接用的已经是新 token）。这条限制是故意的：放开它就等于让旧 token 的持有者也能轮换
- 吊销 = `revoked_at` 置位，不物理删除，保留审计。连接立即断开，close code `4004 revoked`。吊销的设备不计入配额（§ 7.1）。删账号则是物理删除它名下的全部设备记录（§ 2.6）
- `last_seen_at` 和 `last_ip_prefix` 在连接建立、在线期间每 10 分钟、断开时更新（§ 3.1）。`last_ip_prefix` 只在库里：不经任何 HTTP / WebSocket 接口返回，不进日志。它和设备行同生命周期：吊销后不再更新但留在行里（吊销的设备行本来就保留），删账号时随设备行一起删除。用途是运营者离线统计（比如按地区数用户），hub 自己不读它，也不做 GeoIP
- hub **不存设备的 Noise 公钥**。配对关系只是一条 `(device_a, device_b)` 记录，用于路由判定

## 6. 通知

[ADR-37](../decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)。hub 能看到的只有 `notify` 信封外层的明文（`category`、不透明的 `session_id`）和信封的收发设备，推送和邮件也只用这些。

### 6.1 Web Push

- **VAPID**：首次启动生成 P-256 密钥对，存 `${ANYCON_DATA_DIR}/vapid.json`（0600；文件坏了启动报错，不静默重新生成——那会让所有订阅失效）。公钥经 `/api/config.vapid_public_key` 下发（base64url，65 字节未压缩点）。JWT（ES256）的 `aud` 是 endpoint 的 origin，`exp` 12 小时，`sub` 取 `ANYCON_VAPID_SUBJECT`，没设时 `ANYCON_PUBLIC_URL` 是 https 就用它，否则 `mailto:` + `ANYCON_EMAIL_FROM` 的地址，再没有就 `mailto:noreply@<PUBLIC_URL 的主机名>`
- **订阅**按设备存（§ 2.3）；吊销设备时删它的订阅
- **endpoint 白名单**：https，主机是 `fcm.googleapis.com`、`*.push.services.mozilla.com`、`*.push.apple.com`、`*.notify.windows.com` 之一。hub 每条通知都会 POST 这个用户给的 URL，不设限就是 SSRF
- **推给谁**：daemon 发出的每封 `notify` 信封（daemon 本来就给每台已配对设备各发一封），发送方必须是账号里没吊销的 daemon、收件设备必须是同一账号里没吊销的设备（否则忽略）；每台收件设备每分钟最多判定 30 次（防刷，不是环境变量，超出的不推不发邮件，信封转发不受影响）。hub 只推给**这封信的收件设备**的订阅，并且只在它**没有在线连接**时推；再看账号偏好里这个类别的 `push` 开没开。在线的设备照常经 WebSocket 收到信封（页面在后台由页面自己弹系统通知，[web.md § 7](web.md#7-通知)）
- **载荷**（RFC 8291 `aes128gcm` 加密）：

```json
{ "category": "permission_requested", "node": "<daemon device id>", "session": "<session id>" }
```

  `session` 是随机不透明串，`node` 用于客户端点开后直达 `/n/:node/s/:session`。没有任何正文。`enroll_requested` 和 `security`（账号内接入，§ 4.1）的 `session` 为 `null`，点开后直达节点设置的「接入」标签
- **请求头**：`TTL: 3600`（`enroll_requested` 是 300，和接入会话一样长）；`permission_requested`、`enroll_requested` 带 `Urgency: high`，其余 `normal`；`Authorization: vapid t=<JWT>, k=<公钥>`
- **结果**：201 / 2xx 成功；404 / 410 删订阅；其余记一条 warn（只记 endpoint 的主机名和状态码——endpoint 的路径本身是个凭据）。发送在后台任务里做，每个请求 10 秒超时，全 hub 同时最多 16 个，不阻塞信封转发

### 6.2 邮件

- 走 `ANYCON_SMTP_URL`（[deploy.md § 3](../deploy.md#3-环境变量)），和验证码同一条通道
- 类别：`permission_requested`、`error`、`enroll_requested`、`security`
- 条件：账号绑定了邮箱、偏好里这个类别开了 `email`、**账号此刻没有任何 web 设备在线**（web 代表有人在看；一直在线的 SDK / CLI 设备不算，否则一台常驻的 SDK 节点会让邮件永远不发）
- 去重：同一账号同一类别 10 分钟最多一封（daemon 给每台设备各发一封 `notify`，这条同时把它们合成一封）
- 正文是固定模板，中英双语：「节点 X 的一个会话在等你审批」/「节点 X 有设备请求接入」……+ 链接（`${ANYCON_PUBLIC_URL}/n/<node>/s/<session>`，接入相关的是 `/n/<node>/settings?tab=enroll`），不含任何会话内容。节点名取 hub 的设备记录
- 验证码邮件：「你的 Anycon 登录码是 123 456，10 分钟内有效。不是你本人操作就忽略这封邮件。」，按请求的 `Accept-Language` 选中文或英文。发出去的是 `multipart/alternative`：纯文本一份，HTML 一份（字号大，码单独一行放大）。两份末尾都有页脚：一句话介绍 + 项目主页链接（英文 `https://anycon.ai`，中文 `https://anycon.ai/zh`），自建的 hub 发出的也带。HTML 不引用任何外部资源（没有图片、字体、统计像素），页脚链接不带参数。通知邮件仍然只有纯文本

### 6.3 偏好

`notification_prefs(account_id, category, push bool, email bool)`，默认 `permission_requested`、`error`、`enroll_requested`、`security` 全开，`turn_finished`、`follow_up`、`twin_question` 和 `flow_waiting` 只开 push，`session_idle` 全关。`security` 的邮件在手边没有任何已配对设备时最有用（比如口令接入被锁定）。`PUT` 的数组可以只带要改的类别（没出现的不动，重复的取最后一个），回完整结果；未知类别 / 缺字段 `400 bad_request` 且整个请求不生效；`turn_finished` / `session_idle` / `follow_up` / `twin_question` / `flow_waiting` 的 `email` 一律存成 `false`（只有四类会发邮件）。

| 类别 | 缺省 push | 缺省 email |
|---|---|---|
| `permission_requested` | 开 | 开 |
| `turn_finished` | 开 | 关 |
| `error` | 开 | 开 |
| `session_idle` | 关 | 关 |
| `follow_up` | 开 | 关 |
| `twin_question` | 开 | 关 |
| `flow_waiting` | 开 | 关 |
| `enroll_requested` | 开 | 开 |
| `security` | 开 | 开 |

hub 对 `twin_question` 和 `flow_waiting` 只识别类别词，不解析 Twin 的问题或回答，也不解析流程的任何内容。还没升级的 hub 解不了带 `flow_waiting` 的 `notify`，会把它丢掉：推送发不出去，在线的客户端不受影响。所以 hub 要先于 daemon 升级。

## 7. 配额与限速

### 7.1 配额（仅 `multi`）

按账号计，默认值由 `ANYCON_QUOTA_*` 配置（[deploy.md § 3](../deploy.md#3-环境变量)，每项是 ≥ 1 的整数）。管理员可以给单个账号单独设其中任意几项（`PUT /api/admin/accounts/:id/quota`，§ 2.4，[ADR-67](../decisions.md#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)），设了的项以它为准，没设的项跟着全局默认。`single` 没有配额：`auth_ok.quota` 为空，`GET /api/quota` 的上限恒为 `null`；库里单独设的值保留，切到 `multi` 时生效。

| 项 | 默认 | 计什么 | 在哪里检查 | 超限 |
|---|---|---|---|---|
| 设备总数 | 10 | 账号名下未吊销的设备（所有 `kind`，含 daemon） | 配对 / 接入收尾建设备记录时 | `pair_failed { quota }` / `enroll_failed { quota }` |
| daemon 数 | 3 | 其中 `kind = daemon` 的 | 同上 | 同上 |
| 同时在线连接 | 10 | 账号名下此刻在线的**永久**连接（不含临时连接和预览连接） | 设备认证、登记连接时 | `auth_fail { quota }`，随后 `1008` 关闭 |
| 每日配对与接入次数 | 20 | 滚动 24 小时内成功撮合的配对和发起的接入，每个成功的撮合恰好记一次：`pair_begin`（账号已知）、`enroll_begin`，以及 host 没有账号时撮合成立前记在 `pair_join` 的账号上 | `pair_begin`、`enroll_begin` 到达时；`pair_join` 加入前检查、撮合成立前记账 | `pair_failed { quota }` / `enroll_failed { quota }`，不登记 |

执行细节：

- **设备数 / daemon 数**：「数 + 插」是一个事务里的 `INSERT … SELECT … WHERE 数量 < 上限`（每台设备一条），同一账号的并发收尾不会一起冲过上限：SQLite 靠唯一的写者（事务一开始就拿写锁），Postgres 先锁住涉及的账号行（`SELECT … FOR NO KEY UPDATE`，按 id 排序）再数，后到的事务数到的是前一个已提交的结果（§ 8.1）；一次收尾要建两台设备时整批在一个事务里，任何一台超限就一台都不建。吊销设备释放名额（吊销只置位 `revoked_at`，不计入）。重新配对两台已有的设备不建设备记录，不检查
- **在线连接**：检查和登记是连接注册表同一把锁里的一步，并发认证的两条连接不会一起冲过上限。同一设备的新连接顶掉自己的旧连接不算新增（数的是「账号别的设备」）。临时连接不受限；`pair_done` 把临时连接原地升级成正式连接时不检查——一台设备至多一条连接，所以设备数配额仍然封住它
- **每日配对与接入**：严格的滚动 24 小时窗口（不是按日历日清零，不会在零点附近一次放过两倍），计数在内存里，hub 重启清零。规则是**每个成功的撮合恰好记一次**。`pair_begin`、`enroll_begin` 在连接的账号已知时（正式设备，或带登录 cookie 的临时连接）检查并记一次，撮合表在这条登记上记一个「已记账」标记。`pair_join` 加入前先检查加入方的账号（用完了 → `pair_failed { quota }`）；撮合成立之前，登记已记账（host 有账号）就不再记，没记账（host 是第一次启动、没有账号的 daemon）就对加入方的账号检查并记一次——所有校验（短码对得上、没过期、不是自己加入自己、加入方没有别的撮合）都过了才记，记失败（和别的请求竞争到额度刚好用完）回 `pair_failed { quota }`，登记原样留着，撮合表里没有悬着的东西。输错的短码撮合不成，什么都不记。这样一次配对不会让双方各记一次，输错短码不烧名额，第一次启动的 daemon 的配对也不是免费的。加入方没有账号（也没有 host 的账号可记）时没有人可记，受 § 4 和 § 7.2 的 IP 限速约束
- **生效上限**：一个账号每一项的上限是「单独设的值，没有就用全局默认」，只有一份实现。下面这些地方都经它取上限：设备数 / daemon 数在建设备的写事务里从 `account_quotas` 读（和数数、插入在同一个事务里）；在线连接数和每日配对在内存里：hub 启动时把 `account_quotas` 读进内存，写入提交之后更新内存（连接数在路由表的锁里检查，那里不能查库）；`auth_ok.quota`、`quota_update`、`GET /api/quota` 报的上限也是生效值。管理员改了之后，hub 给这个账号此刻在线的永久连接发一次 `quota_update`。调低不追溯：已有的设备和连接不动，只拦新的
- **日志**：超限只记 `limit = "devices" | "daemons" | "connections" | "daily_pairings"`，不记账号 id

**用量**：`auth_ok.quota` 在连接时带上（`devices`、`devices_max`、`daemons`、`daemons_max`、`connections`、`connections_max`）；之后账号的设备被创建、被吊销（API 或 `control.revoke`），或在线连接上线、下线，hub 向该账号此刻在线的**其他**永久连接发 `quota_update`（刚认证的那条已经在 `auth_ok` 里拿到了）。每日配对次数不在推送里，Web 在「设置 → 配额」用 `GET /api/quota`（§ 2.3）展示全部四项。队列配额（50 条 / 256 KiB / 1h，队列开启时）见 protocol.md § 7.2，目前没有实现。

**不限流量字节数**。hub 只转发，流量成本低；限制字节会让「传一个日志文件」这种合理需求变得难受。预览流量另有按账号的预算（§ 13.5）。

### 7.2 限速（两种模式都有）

| 对象 | 默认 |
|---|---|
| `POST /auth/token` | 10 次 / 分钟 / IP |
| `POST /auth/email/send` | 1 次 / 60 秒 / 邮箱；5 次 / 小时 / IP；**每个邮箱每天最多发 10 个码**（不管请求来自哪个 IP） |
| `POST /auth/email/verify` | 每个码尝试 5 次作废（一次提交对这个邮箱所有有效的码各计一次：同一时刻能提交的猜测仍不超过 5 次）；20 次 / 分钟 / IP；**每个邮箱每天累计验证失败 30 次后，当天不再接受这个邮箱的码**（换 IP 也一样；被人这样锁住的账号仍可用 token 登录） |
| `POST /api/me/email` | 5 次 / 小时 / IP（和登录发码各用各的桶）；60 秒重发限制按（账号，邮箱）计；每个邮箱每天最多 10 个绑定码（和登录码分开计）。刚绑定完马上用同一个邮箱登录不会被挡 |
| `POST /api/me/email/verify` | 20 次 / 分钟 / IP；失败至少 250 ms 才回；每个邮箱每天累计失败 30 次后当天不再接受（和登录分开计） |
| `POST /api/push/subscriptions` · `/api/push/test` | 30 次 / 分钟 / 账号 |
| OAuth start | 20 次 / 分钟 / IP |
| WebSocket 升级 | 30 次 / 分钟 / IP（预览域名上的另算，见 § 13.4） |
| `POST /api/preview/tokens` | 60 次 / 分钟 / 设备 |
| `pair_join` | 10 次 / 分钟 / IP |
| `enroll_begin` | 10 次 / 分钟 / IP；30 次 / 小时 / 账号 |
| 邀请链接尝试 | 10 次 / 分钟 / IP |

邮箱相关的每日上限超出时回 `429`，`Retry-After` 可能是几个小时；这些计数和其它限速桶一样在内存里，hub 重启就清零。知道某个邮箱地址的人能用掉它当天的码额度、或一直占着 60 秒的重发窗口——这是接受的拒绝服务，token 登录不受影响。

限速键是真实 IP，依赖 `ANYCON_TRUSTED_PROXIES`；**IPv6 按 /64 归并**（一个住宅前缀内的地址共用一个桶，轮换地址绕不过去）。默认受信网段是 `172.16.0.0/12`（Docker 默认桥接网段）：不在 Docker 里部署时必须显式设置，否则反代后所有人共用反代 IP 的桶，或者（客户端恰好在这个网段）能伪造 `X-Forwarded-For`。`ANYCON_PUBLIC_URL` 是 https 时 cookie 始终带 `Secure`（名字也就始终带 `__Host-` 前缀，§ 2.2），不看转发头。令牌桶，内存实现，每个 hub 进程各自计数、重启清零。换成 Postgres 存储也一样：Postgres 只换存储，限速计数、每日配对名额、在线连接表和配对撮合都在进程内存里，所以 hub 仍然只能跑一个实例（[deploy.md § 1](../deploy.md#1-边界)）；多开几个实例指向同一个库，限速是各算各的，路由表也不共享，不是支持的部署方式。

## 8. 数据表

全部是元数据。注释里标 **(密文)** 的只有可选队列一处。

| 表 | 内容 |
|---|---|
| `accounts` | id、display_name、email（可空；`lower(email)` 唯一）、is_admin（库里的标记，不含 `ANYCON_ADMIN_EMAILS` 派生的管理员，§ 2.4）、created_at；停用（§ 2.7）：suspended_at_ms、suspended_by（操作者的账号 id，不设外键）、suspend_note（管理员写的备注，≤ 500 个字符），都可空；last_seen_ms（名下任一设备最近一次被看到的时间，`NOT NULL DEFAULT 0`，0 = 从没有过；在写 `devices.last_seen_ms` 的同一处更新，只往前走、不往回拨，吊销的设备不算；迁移时用已有设备的最大值回填。由 `devices.last_seen_ms` 推出，不是新的一类数据，单独一列是为了按它排序翻页） |
| `account_quotas` | 单独配额（§ 7.1）：account_id（主键，随账号级联删除）、devices、daemons、connections、daily_pairings（各自可空，空 = 用全局默认）、updated_at_ms、updated_by。四项全空时没有这一行 |
| `account_tokens` | 登录 token 哈希、label、last_used_at |
| `passkeys` | credential id、公钥、counter、label、transports |
| `identities` | provider、subject（提供方的稳定用户 id）、account_id、created_at_ms；`(provider, subject)` 主键，`(account_id, provider)` 唯一（一个账号在一个提供方最多一个身份）；随账号级联删除。**只有这四列**：不存用户名、邮箱、头像，更不存 access token |
| `web_sessions` | 浏览器登录会话：token 哈希、ua、ip 前缀、created、last_seen、expires |
| `email_codes` | 规范化的邮箱、用途（`login` / `bind`）、账号（`bind` 时）、码哈希、过期、尝试次数、创建时间。登录码每个邮箱最多同时有 3 个有效的（新码不让旧码作废，别人请求新码顶不掉你手里那个）；绑定码按（账号，邮箱）存，别的账号请求同一个邮箱的绑定码影响不到你；`accounts` 另有 `lower(email)` 的唯一索引兜底 |
| `oauth_states` | state 的哈希（主键）、provider、用途（`login` / `link` / `invite`）、account_id（`link` 用途）、invite_hash（`invite` 用途）、next_path、PKCE verifier、创建和过期时间。10 分钟有效，回调时原子取走（单次使用），过期的行由每分钟的清理任务删除；随账号级联删除 |
| `invites` | code 哈希、created_by、note、expires、used_by |
| `devices` | 见 § 5（轮换用的 `prev_token_hash`、`prev_token_expires_at_ms`、`token_rotated_at_ms` 三列在迁移 `0004_token_rotation.sql`；`last_ip_prefix`——最近一次被看到时的 IP 前缀，不是完整 IP——在 `0005_device_ip_prefix.sql`） |
| `pairings` | device_a、device_b、created_at；无向，存归一化顺序 |
| `push_subscriptions` | id、device_id（唯一：一台设备一条）、endpoint、p256dh、auth、created |
| `notification_prefs` | 见 § 6.3 |
| `queue` | **(密文)** 可选离线队列：to_device、seq、from_device、body、enqueued_at |
| `hub_audit` | 见 § 9 |
| `hub_samples` | 趋势采样（§ 11）：ts_ms（主键）；采样那一刻的在线计数 online_accounts、online_devices、online_daemons、online_clients、connections、previews；库里的账号数 accounts 和未吊销的设备数 devices；十二个计数器（§ 11）在这一段里的增量。都是整数列，没有任何账号、设备或 IP。保留 30 天 |
| `preview_labels` · `preview_tokens` | 预览 label 绑定的节点、预览令牌哈希（§ 13.7） |
| `kv` | schema 版本等杂项；`single` 的 bootstrap token 哈希（`admin_token_hash`）和 bootstrap 管理员的账号 id（`bootstrap_admin_id`，§ 2.4）（VAPID 密钥在 `${ANYCON_DATA_DIR}/vapid.json`，不在库里，§ 6.1） |

进行中的配对（`match_id`、撮合状态）、进行中的接入会话、限速计数和每日配对次数**只在内存**，不落库。`identities` 和 `oauth_states` 在迁移 `0003_identities.sql` 里，设备 token 轮换的三列在 `0004_token_rotation.sql` 里，`devices.last_ip_prefix` 在 `0005_device_ip_prefix.sql` 里，账号停用的三列和 `account_quotas` 在 `0006_account_admin.sql` 里，`accounts.last_seen_ms`、`hub_audit.actor_id`、`hub_samples` 和管理控制台用的索引（`accounts (last_seen_ms, id)` / `(created_at_ms, id)`，`hub_audit (account_id, id)` / `(event, id)` / 只含非空行的 `(actor_id, id)`）在 `0007_admin_console.sql` 里；迁移只前进。

### 8.1 存储后端：SQLite 和 Postgres

`ANYCON_DATABASE_URL` 不设（或 `sqlite:…`）用 SQLite，`postgres://…` / `postgresql://…` 用 Postgres（[ADR-12](../decisions.md#adr-12-sqlx-双后端trait-抽象)）。hub 的其余代码只依赖 `Store` trait，两个实现的行为一致，由同一套测试（`crates/hub/src/store/conformance.rs`）验证。

- **迁移**：两套，`crates/hub/migrations/sqlite/` 和 `crates/hub/migrations/postgres/`，编号和名字一一对应（`0001_init`、`0002_preview`、`0003_identities`、`0004_token_rotation`、`0005_device_ip_prefix`、`0006_account_admin`、`0007_admin_console`……），启动时跑当前后端那一套，只前进。以后加迁移两边按同一个编号各加一份（有测试检查两个目录的文件名一致）。库里记着本版本不认识的迁移（数据是更新版本的 hub 写的）时，hub 拒绝启动，说明这个 SQLite 文件或 Postgres 库是更新版本写的、该用更新的版本或恢复升级之前的备份；启动时应用了新的迁移，记一条 info 日志（`from`、`to` 是迁移前后的最新迁移编号，新库的 `from` 为 0），没有新迁移不记
- **类型**：毫秒时间戳是 SQLite `INTEGER` / Postgres `BIGINT`（Rust 侧 `u64`，字段名以 `_ms` 结尾；`devices` 的 `prev_token_expires_at_ms`、`token_rotated_at_ms` 也是，`prev_token_hash` 是 `TEXT`）；布尔（`is_admin`、`push`、`email`）是 `INTEGER` 0/1 / `BOOLEAN`；自增 id（`email_codes.id`、`hub_audit.id`）是 `AUTOINCREMENT` / `GENERATED ALWAYS AS IDENTITY`；`hub_audit.detail` 是 JSON 文本，两边都是 `TEXT`（Postgres 不用 JSONB：hub 不解析它）。`preview_labels`、`preview_tokens` 在 Postgres 里多一个 `seq` 自增列：SQLite 靠隐含的 rowid 给同一毫秒写入的行排先后，Postgres 没有 rowid
- **排序规则**：SQLite 的文本按字节比较，Postgres 的默认排序规则随数据库的 locale。需要和代码里一致的地方（`pairings` 的 `device_a < device_b`、`ORDER BY id`、keyset 分页的游标）在 Postgres 里显式用 `COLLATE "C"`，所以两边的排序和翻页结果相同

**并发**：SQLite 只有一个写者，「先查再写」的逻辑放进一个写事务就天然串行。Postgres 是多写者（`READ COMMITTED`），每一处用行锁、advisory 锁或唯一约束保证相同的结果，撞上死锁（`40P01`）或串行化失败（`40001`）时整个事务重试几次。逐项对照：

| 操作 | Postgres 怎么保证 |
|---|---|
| 设备数 / daemon 数上限（`create_devices_within_limits`） | 先 `SELECT … FOR NO KEY UPDATE` 锁住涉及的账号行（按 id 排序），再 `INSERT … SELECT … WHERE 数量 < 上限`（上限在同一条语句里从 `account_quotas` 取，没有就用传入的默认值）：同一账号的并发建设备排队，后到的事务数到的是前一个已提交的结果 |
| 停用账号（`suspend_account`） | 一个事务：`UPDATE accounts`（已停用时只换备注，不动时间和操作者），再删这个账号的浏览器会话和预览令牌。和并发的登录（建会话）谁先谁后都没关系：会话查找另外看内存里的停用集合 |
| 单独配额（`set_account_quota`） | `INSERT … ON CONFLICT (account_id) DO UPDATE`，四项全空时 `DELETE`；账号不存在时外键失败，返回「不存在」 |
| 邀请只能兑换一次（`redeem_invite`、OAuth 带邀请码注册） | 一条 `UPDATE … WHERE used_by IS NULL AND 未过期`：并发的第二条等第一条提交，在新版本上重新判断，不满足就是 0 行，整个事务回滚（不留账号） |
| 邮箱、外部身份唯一（`create_account_with_email`、`set_account_email`、`link_identity`、`create_account_with_identity`） | 唯一约束；并发的第二个写入等第一个提交或回滚，再报冲突。账号 + 身份 + 邀请在一个事务里，任何一步冲突都什么都不留 |
| 一次性取走（`take_oauth_state`、`take_email_code`） | 一条 `DELETE`（`RETURNING`）：并发的第二条等第一条提交，找不到行，只有一个赢家 |
| 验证码尝试次数（`attempt_email_codes`） | 事务里先 `SELECT … ORDER BY id FOR UPDATE` 锁住这一组里还能猜的码（拿到锁后重新判断 `attempts < max`），再 `UPDATE … RETURNING`：并发提交一共只有 `max_attempts` 次比较的机会 |
| 每组验证码最多留 `keep` 条（`put_email_code`） | 先拿这一组（邮箱，用途，账号）的 advisory 事务锁（行锁锁不住还没有的行）：同一组的并发登记排队，修剪看到的是前一个的结果 |
| 预览 label 先到先得、每节点 label 数、每设备令牌数（`issue_preview_token`） | 先 `SELECT … FOR NO KEY UPDATE` 锁住节点和签发设备的 `devices` 行（按 id 排序）：同一节点 / 设备的并发签发排队；label 的先到先得靠主键上的 `ON CONFLICT DO NOTHING` |
| 吊销设备（`revoke_device`） | 先 `SELECT … FOR UPDATE` 锁设备行：和并发的配对、令牌签发（外键检查拿 `FOR KEY SHARE`）互斥，之后的删除看得到它们已提交的行；并发的第二次吊销在新版本上看到已吊销，返回空 |
| 设备 token 轮换（`rotate_device_token`） | 一条 `UPDATE`，`WHERE` 里带「没吊销、`token_hash` 还是请求方认证用的那个、距上次轮换够久」，和 SQLite 一样：并发的第二条等第一条提交（行锁），Postgres 在新版本的行上重新判断 `WHERE`，`token_hash` 已经变了，0 行，只有一个赢家；随后的 `SELECT` 区分 `Stale` / `TooSoon` / `Unavailable`。它和吊销（`FOR UPDATE`）互斥：吊销先提交就是 `Unavailable` |
| 在线设备的 `last_seen` 定期刷新（`touch_devices_seen`） | 每块一个事务，行按设备 id 的字节序逐条 `UPDATE`（和别处锁 `devices` 行的顺序一致）；撞上死锁整块重试，更新本身是幂等的 |
| 账号的 `last_seen_ms`（`touch_device_seen` / `touch_devices_seen` 之后） | 设备那一步提交之后单独一条语句：先 `SELECT … ORDER BY id COLLATE "C" FOR NO KEY UPDATE` 按 id 锁住涉及的账号行，再 `UPDATE … SET last_seen_ms = GREATEST(last_seen_ms, 新值)`。不和设备行放在一个事务里，是为了不和删账号（先锁账号、再锁设备）反着拿锁；撞上死锁重试。`GREATEST` 让晚到的旧时间不把它往回拨，所以重试和并发的刷新谁先谁后都一样 |
| 删账号（`delete_account`） | 先 `SELECT … FOR UPDATE` 锁账号行：并发的第二个删除等第一个提交，看不到这个账号，返回 `false`，不多写墓碑审计 |

「移除登录方式」一类跨多条语句的读后改（解绑邮箱、解除 OAuth 绑定、删登录 token）靠 hub 进程内按账号的锁串行化，不在库里，和后端无关。每日配对名额、限速、在线连接数在内存里，不涉及存储。库里没有「最后一个管理员不能取消」这类规则：取消管理员只拦 `single` 的 bootstrap 管理员和 `ANYCON_ADMIN_EMAILS` 派生的管理员，两者都只看配置，不看库里的状态。

- **差异**：账号搜索两边一致（只有 ASCII 字母不区分大小写，§ 2.4）。Postgres 的 `TEXT` 不能含 NUL（`\0`），自由文本字段（设备名、备注、UA 等客户端给的字符串）写入前去掉 NUL，SQLite 原样存。`/api/admin/status` 的数据库大小：SQLite 是库文件大小（`page_count × page_size`），Postgres 是整个数据库（`pg_database_size`）的大小
- **连接**：Postgres 的连接 URL 是 libpq 风格（`postgres://用户:密码@主机:端口/库名?sslmode=…`），TLS 用 rustls（内置 webpki 根证书，`sslrootcert` 可指定自己的 CA）。连接池上限 10，建立连接最多等 10 秒；连不上、认证失败、迁移失败时 hub 带着原因（主机、端口、库名和驱动的错误，不含密码）退出。只有 hub 自己的表（`_sqlx_migrations` 加 § 8 里的表）放在连接的默认 schema（`search_path` 的第一个）里

## 9. hub 侧审计

记录账号层面的安全事件，供账号设置页的「安全活动」和管理员页使用：

`login_ok` / `login_fail`（`detail.method`：`token` / `invite` / `email` / `github` / `google`，IP 前缀、UA）· `account_created`（`detail.method`：`email` / `github` / `google` / `invite`，即这个账号是怎么建出来的）· `email_changed`（`bound` / `changed` / `removed`，不记邮箱）· `token_created` / `token_deleted` · `identity_linked` / `identity_unlinked`（`detail.provider`）· `admin_granted` / `admin_revoked`（`account_id` 是目标账号，`detail.by` 是操作者的账号 id）· `account_suspended` / `account_unsuspended`（同上；停用备注不进审计）· `quota_changed`（同上，另有 `detail.limits`：改完之后单独设的四项，`null` 是用默认）· `sessions_revoked`（管理员踢掉了这个账号的浏览器会话：`detail.by`、`detail.count`）· `device_paired` · `token_rotated`（设备轮换了自己的 token：`device_id`、IP 前缀，不记 token）· `enroll_started`（节点、IP 前缀）/ `device_enrolled`（hub 不知道用的是哪种方法；接入只记它，不再同时记 `device_paired`）· `device_revoked`（`detail.by_device` 是发起吊销的设备；管理员吊销的是 `detail.by`，操作者的账号 id）· `invite_created` / `used` · `account_deleted`（`detail.by`：`self` / `admin`）。passkey 的 `passkey_added` / `removed` 随 passkey 一起做

**操作者**（`actor_id` 列，[ADR-68](../decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里) 第 4 条）：管理员对别的账号做的操作写入操作者的账号 id——`admin_granted` / `admin_revoked`、`account_suspended` / `account_unsuspended`、`quota_changed`、`sessions_revoked`、管理员发起的 `device_revoked` 和 `account_deleted`。`detail.by` 照旧写。其余事件（包括用户自己的吊销和删除）这一列是空的，响应里没有这个字段；升级之前的行不回填。`GET /api/admin/audit?actor=` / `?by_admin=1` 按它过滤。

删账号（§ 2.6）会把这个账号自己的审计行（包括登录记录）一起删掉，只留一行没有 IP 和 UA 的 `account_deleted`。

保留 90 天，自动清理。每次失败的登录都写一行（`login_fail` 还没有聚合），持续的分布式暴力尝试会让表变大。不记录任何信封内容、不记录 `data` 信封的收发（那是流量日志，不是审计）。

## 10. 日志纪律

| 记录 | 不记录 |
|---|---|
| 连接建立 / 断开，设备 id，close code | 任何 `body` 字节，包括 `notify` 的密文部分 |
| 信封 kind、大小、是否投递 / 丢弃（debug 级） | device token（含轮换前后的新旧 token）、登录 token、cookie、Authorization，以及它们的哈希 |
| HTTP 路由模板、状态码、耗时（不记实际 URI，所以回调地址里的 `code` / `state`、路径里的邀请码不会进日志） | 邮箱地址（用哈希前 8 位代替）、邀请码 |
| 限速触发、配额拒绝（只记是哪一项，不记账号 id）；设备 token 轮换成功、被频率限制忽略的 `rotate_token`（只记设备 id） | OAuth `code`、`state`、PKCE verifier、access token、client secret，验证码 |
| 推送结果（endpoint 主机名 + 状态码）、邮件发送结果（收件人哈希前 8 位 + SMTP 状态） | 推送 endpoint 的路径、p256dh / auth、VAPID 私钥、SMTP 密码、邮件正文 |
| OAuth：提供方名、用途（`login` / `link` / `invite`）、失败的类别和提供方返回的状态码；账号删除：谁发起的（`self` / `admin`）和规模（设备数、连接数）；账号停用 / 恢复、管理员踢会话：关掉了几条连接 | OAuth 提供方给的用户 id（`subject`）和邮箱、提供方的响应内容、被删 / 被停用账号的 id、停用备注、管理员邮箱（`ANYCON_ADMIN_EMAILS` 只记个数）、支持邮箱 |
| | 配对的 `match_id`（短码的函数） |
| | 预览令牌；预览域名上的请求路径和 label（请求只记 `(preview)`，连接只记临时 id 和节点） |
| 采样写库失败、过期采样清理失败（warn，只有错误） | `/metrics` 的 token（对的和错的都不记） |

`tracing` 字段化输出，默认 `info`。这条表格是 code review 的检查项，不是建议。

## 11. 生命周期与运维

- **启动**：读配置 → 校验 → 跑 migration → 生成 bootstrap token（仅 `single`）/ VAPID（首次）→ 监听。任一步失败直接退出并打印原因。校验：
  - `ANYCON_MODE` 只能是 `single` 或 `multi`（不区分大小写）；`ANYCON_PUBLIC_URL` 必须是 http(s) URL
  - `multi` 必须至少有一种登录途径（配了 SMTP，或任一 OAuth 提供方），否则退出：没有 bootstrap token，没人登录得进来
  - 每个 OAuth 提供方的 `CLIENT_ID` / `CLIENT_SECRET` 要么都配要么都不配，值不能含空白和控制字符
  - `ANYCON_METRICS_TOKEN` 设了就至少 16 个字符、不含空白和控制字符（两种模式都校验，错误里不回显它）
  - `ANYCON_ADMIN_EMAILS` 里每一项必须是合法邮箱，`ANYCON_QUOTA_*` 必须是 ≥ 1 的整数。**两种模式都校验**（笔误早点暴露，切换模式时不会才炸）；错误里不回显邮箱（只报第几项）和 secret。空白的值当作没设
  - 警告而不是错误：在不用它的模式里设了（`single` 里的 `ANYCON_ADMIN_EMAILS` / `ANYCON_QUOTA_*`，`multi` 里的 `ANYCON_ADMIN_TOKEN`）→ 「ignored」；配了 OAuth 但 `ANYCON_PUBLIC_URL` 不是 https（提供方要求 https 回调，本机开发除外）；`multi` 里 `ANYCON_ADMIN_EMAILS` 为空（只有库里已有管理员标记的账号能管理这个 hub）。日志里管理员邮箱只记个数
- **版本**：hub、Web UI 和预览运行时一起发布，共用一个版本号，格式是「年.月.当月第几次」，写在 `crates/hub/Cargo.toml`，和节点的 `anycon` 无关（[ADR-95](../decisions.md#adr-95-hub-和-web-ui-单独编号单独发布)）。`/healthz`、`/api/config`、`/api/admin/status` 和 `/metrics` 报的都是它，只用来显示，不用来判断兼容
- **升级**：migration 只前进；跨多个版本升级时逐个 migration 跑。回滚靠备份
- **备份**：`anycon-hub backup <path>` 用 SQLite online backup API 导出一致快照，容器里可 `docker exec`。Postgres 用 `pg_dump`（只备份库；`ANYCON_DATA_DIR` 里的 `vapid.json`、`admin-token` 不在库里，要另外备份，[deploy.md § 5](../deploy.md#5-备份)）。（**v0.1 没有 `backup` 子命令**，只有 `serve` / `healthcheck` / `version`；先停容器拷 `/data`，或在宿主机用 `sqlite3 hub.db ".backup …"`。v0.1.x 补）
- **关停**：SIGTERM → 停止接受新连接 → 对所有连接发 `4002 restarting` → 最多等 5 秒 → 退出
- **计数器和依赖状态**（[ADR-68](../decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里) 第 5 条）：hub 进程内存里十二个计数器，从启动算起，每次加一是一次 relaxed 原子加法：`login_ok` / `login_fail` / `accounts_created`（写同名审计时加）、`ws_auth_fail`（WebSocket 认证失败或被拒，包括配额拒绝的连接）、`rate_limited`（任何一处限速触发，含 WebSocket 每条连接的字节预算超限）、`quota_rejected`（任何一项配额拒绝：连接数、设备数、每日配对）、`envelopes_forwarded`（交给对端连接的信封）、`envelopes_undelivered`（对端不在线，或被背压退回 / 丢弃）、`emails_sent` / `emails_failed`、`pushes_sent` / `pushes_failed`。只有数量，没有账号、设备、IP 的维度。依赖状态：`smtp`、`push`、`github`、`google` 各记最近一次成功和最近一次失败的时间，在 hub 真的用到它们时记（发信、发推送、OAuth 回调里换 token / 取资料），不主动探测；推送订阅已失效（`404` / `410`）是推送服务正常的回答：记推送服务成功，`pushes_sent` / `pushes_failed` 都不加；OAuth 提供方拒绝了授权码（比如码已经用过）同样记成功；连不上、超时、别的状态码、响应不对记失败。重启后都从零开始。`GET /api/admin/status`（§ 2.4）和 `/metrics`（§ 2.1）读的是同一组
- **采样**（第 6 条）：每 `Timing::sample_interval`（5 分钟，没有对应的环境变量，测试里调短）对齐到整点往 `hub_samples` 写一行（§ 8）：此刻的在线计数、库里的账号数和设备数、各计数器从上一行到这一行的增量。同一个时间戳只写一次；写失败记一条 warn，这一段的增量就丢了（不重试）。hub 停着的时段没有行，重启前最后不满一段的增量丢掉。每小时删掉 30 天之前的行。`GET /api/admin/series`（§ 2.4）读它
- **指标**：`/metrics`（§ 2.1），配了 `ANYCON_METRICS_TOKEN` 才有。没有直方图，没有设备 id 维度

## 12. 不在 hub 里的东西

每次给 hub 加功能前过一遍：

- 会话列表、项目列表、搜索 → daemon
- 「哪个 agent 可用」「模型列表」 → daemon（见 [daemon.md § 5](daemon.md#5-agent-探测与能力声明)）
- 附件存储 → daemon
- 用户偏好里和内容有关的（默认模型、显示思考过程）→ 客户端本地或 daemon；hub 只存通知渠道偏好这种和路由有关的
- 多账号共享一台 daemon → 「团队」功能，路线图「之后再说」

## 13. 预览

[ADR-39](../decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)。hub 在第二个泛域名上为 dev server 预览提供一个很小的 HTTP 表面和一种新的 WebSocket 连接；隧道里的内容 hub 看不到（[protocol.md § 11](../protocol.md#11-预览隧道)）。目录预览（[ADR-62](../decisions.md#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)）走同一套，hub 这边没有区别：label 背后是端口还是项目目录，只有 daemon 知道。

### 13.1 配置

| 变量 | 默认 | 说明 |
|---|---|---|
| `ANYCON_PREVIEW_URL` | （空 = 关闭预览） | 预览 origin 的模板：`https://*.<预览域名>[:端口]`，`*` 只能是最左边的一整段，代表 label。必须是 https；唯一的例外是本机开发和测试：主机是 `localhost` 或以 `.localhost` 结尾时可以是 http（如 `http://*.preview.localhost:8900`）。**`multi` 里预览域名不能和 `ANYCON_PUBLIC_URL` 的主机在同一个可注册域名下**（按 Public Suffix List 算 eTLD+1，`localhost` 一类除外），否则启动报错：同站的子域能往父域写 cookie、发同站请求，而 `multi` 是开放注册。**`single` 允许同站**（`hub.your-domain.com` 配 `*.preview.your-domain.com`、`*.hub.your-domain.com` 或 `*.your-domain.com`），启动时打一条警告，风险和适用范围见 § 13.8。两种模式都拒绝：域名本身就是公共后缀（`*.com`、`*.co.uk`）、带用户名密码、端口 0、主机是 IP。Public Suffix List 里的动态 DNS 后缀（`duckdns.org`、`dedyn.io` 一类）下每个子域各算一个可注册域名，所以 `*.myhub.duckdns.org` 和任何别的域名都不同站。二级泛域名（`*.preview.example.net`）可以，但 Cloudflare 的免费证书不覆盖它（[deploy.md](../deploy.md)）。公共 hub 是 `https://*.aiplace.app` |
| `ANYCON_PREVIEW_BYTES_PER_MIN` | `536870912`（512 MiB），最小 `205824` | 每个账号预览流量（两个方向合计）每分钟的字节预算，令牌桶（§ 13.5） |
| `ANYCON_PREVIEW_MAX_CONNECTIONS` | `16` | 每个账号同时在线的预览连接数上限 |

启动时 info 打出生效的预览 origin 模板（没配就打「preview disabled」）；`single` 里预览域名和 hub 同站时另打一条 warn。

### 13.2 预览域名上的 HTTP

`Host`（经受信反代时取原始 `Host`，不看 `X-Forwarded-Host`；HTTP/2 取 authority）匹配 `<label>.<预览域名>[:端口]` 的请求走这里，其余照旧走 § 2。匹配不区分大小写，忽略末尾的点；配置里没写端口时端口可写可不写（写也只能是默认端口），写了端口就必须一致。预览域名本身（没有 label 的那一层）不算，照旧走主站；`ANYCON_PUBLIC_URL` 的主机名也不算，哪怕它落在预览域名下（`single` 里 hub 在 `hub.your-domain.com`、预览在 `*.your-domain.com`），只比主机名、不看端口。label 必须是 26 位小写 base32（`[a-z2-7]{26}`），不是的 → `404`（纯文本）。预览域名上**没有** Web UI、`/api`、`/auth`；Web UI 的 origin 上也**取不到**预览的任何文件——两份前端分开构建（`web/dist`、`web/dist-preview`）、分开嵌入。否则 Web UI 的 origin 上可能被注册一个隧道到别人节点的 service worker，读走 IndexedDB 里的私钥。

| 路径 | 说明 |
|---|---|
| `GET /v1/ws` | 预览连接（§ 13.4） |
| `GET /__anycon/config.json` | `{ label, hub_origin, protocol_version }`（`hub_origin` 是 `ANYCON_PUBLIC_URL` 的 origin），`Cache-Control: no-store` |
| `GET /__anycon/enter` | 引导页（`web/dist-preview/index.html`） |
| `GET /__anycon/sw.js` | 预览的 service worker。带 `Service-Worker-Allowed: /`、`Cache-Control: no-cache` |
| `GET /__anycon/<其他文件>` | `web/dist-preview` 里的文件（整个目录递归嵌入，`Content-Type` 按扩展名，`.wasm` 是 `application/wasm`）；`/__anycon/assets/*` 是 immutable，其余 `no-cache`；不存在 `404`。`/__anycon/` 本身回引导页 |
| 其他 `GET` / `HEAD` | 引导页，`200`，`Cache-Control: no-store`。service worker 还没接管（第一次打开、硬刷新、被浏览器清掉）时页面请求会落到这里，引导页装好 service worker 后重新加载 |
| 其他方法 | `405`（`HEAD /v1/ws` 也是） |

响应头：HTML 带下面的 CSP；所有响应带 `X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`。**不带** `X-Frame-Options` 和 COOP（要能被 Web UI 嵌入，嵌入方由 `frame-ancestors` 限定）。

```
default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'; img-src 'self' data:;
style-src 'self' 'unsafe-inline'; worker-src 'self'; frame-ancestors <ANYCON_PUBLIC_URL 的 origin>;
base-uri 'none'; form-action 'none'
```

这份 CSP 只管引导页；dev app 的页面由 service worker 合成，头部见 [web.md § 13.2](web.md#132-预览运行时)。

### 13.3 预览令牌 `POST /api/preview/tokens`

在 hub 的主域名上（§ 2.3 一侧）。只认设备 token：`Authorization: Bearer <device token>`，不看 cookie；照常要 `X-Anycon: 1`。

- 请求 `{ node, label }`。`label` 是 daemon `preview.open` 给的
- 校验：没配预览 → `404 preview_disabled`；`label` 格式不对 → `400 invalid_label`；调用的设备不是本 hub 未吊销的正式设备 → `401 unauthorized`；`node` 不是同账号未吊销的 daemon，或调用设备没和它配对 → `404 not_found`；`label` 已经绑定到**别的**节点 → `409 label_taken`；这个节点已绑定 256 个 label → `409 too_many_labels`
- 第一次见到的 `label` 绑定到 `node`（`preview_labels`）。签发令牌：32 字节随机数的 hex，库里只存 blake2s 哈希，24 小时有效；同一设备未过期的令牌超过 64 个时删掉最旧的（还在用它的预览连接随之以 `4004` 关掉）
- 限速按设备计，认证通过的请求都算（包括随后因为参数不对被拒的）
- 回 `200 { token, origin, expires_at_ms }`，`origin` 是 `https://<label>.<预览域名>[:端口]`

### 13.4 预览连接

- 升级：只在预览域名上的 `GET /v1/ws`。`Origin` 必须**正好**等于这个请求的预览 origin（scheme + 主机 + 端口），没有 `Origin` 或不一致都是 `403 origin_not_allowed`。另算一个 IP 限速桶：120 次 / 分钟 / IP（service worker 被浏览器回收后会重连）
- 认证：第一帧 `auth { preview_token, protocol_version, client }`，不能带 `device_token`、`client.kind` 必须是 `web`，否则 `auth_fail { protocol }`。令牌不存在、过期、或绑定的 label 不是主机名里的 label → `auth_fail { invalid }`；这个账号的预览连接已满 → `auth_fail { quota }`。协议版本规则照旧
- 身份：分配临时 id（`new_id()`），`auth_ok { device_id, peers_online }`，节点在线时 `peers_online = [node]`。它不是设备：不进 `devices`、不算「web 设备在线」（不影响推送判断）、不受临时连接 10 分钟的限制
- 路由：预览连接的对端集合只有 `node`，节点的连接把它加进对端集合。只转发它和节点之间的 `handshake` / `data`；它发的控制消息一律忽略，`notify` 和发给别人的信封回 `dropped { not_paired }`
- 上下线：预览连接认证成功时给节点（在线的话）发 `preview_peer { peer, label }`，**不发** `peer_online`；它断开时给节点发 `peer_offline`。节点上线（含重连）时，hub 把这个节点所有在线的预览连接重新加进它的对端集合，逐条发 `preview_peer`，并给这些预览连接发 `peer_online { node }`；节点下线时给它们发 `peer_offline { node }`
- 结束：令牌过期、被删（设备或节点被吊销，§ 13.6，或者被每设备 64 个的上限挤掉）时 hub 以 `4004` 关掉用它的连接；预览页把 `4004` 当终态，不自动重连。过期在内存里每秒比一次；吊销时立即关；令牌是否还在库里每 5 秒复核一次兜底

### 13.5 流量预算

- 预览连接发给节点的、节点发给预览连接的 `data` / `handshake` 信封，都从**账号的预览预算**里扣（`ANYCON_PREVIEW_BYTES_PER_MIN`，令牌桶，只在转发成功后扣），**不扣**发送连接自己的每连接字节预算。每连接的信封速率上限（500 / 秒）照旧
- 超出预算：照 § 3.3 退回 `backpressure`（`data` 进粘住集合），另外每秒至多一条 `rate_limited { retry_after_ms, to }`，`to` 是被暂停的那个对端（节点发往预览连接时是预览连接的 id，反过来是节点 id）。发送方只暂停发往 `to` 的信封
- 「一直被限速退回 10 秒就断开」只看每连接预算；预览预算的退回不计入，否则一个大流量的预览会把 daemon 的连接整个断掉

### 13.6 吊销与清理

- 吊销设备（`DELETE /api/devices/:id` 或 `control.revoke`）：删掉它签发的预览令牌，关掉用这些令牌的预览连接（`4004`）
- 吊销节点：删掉它的全部 label 和令牌，关掉它的预览连接
- 过期令牌由后台任务每分钟清一次

### 13.7 数据表

| 表 | 内容 |
|---|---|
| `preview_labels` | label（主键）、node_id、account_id、created_at_ms |
| `preview_tokens` | token_hash（主键）、label、node_id、account_id、device_id（签发它的设备）、created_at_ms、expires_at_ms |

都是元数据：hub 知道哪个账号的哪台节点有哪些 label、谁什么时候申请了令牌；不知道 label 对应哪个端口或目录。新表放在新的 migration（`0002_preview.sql`，SQLite 和 Postgres 各一份）里。

### 13.8 预览域名和 hub 同站（只有 `single`）

[ADR-66](../decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)。`single` 里账号都是部署者自己建的或邀请的，所以允许预览域名和 `ANYCON_PUBLIC_URL` 在同一个可注册域名下，部署者不必再准备一个域名。hub 的行为只有两处不同：启动时不报错而是打警告（§ 13.1），hub 自己的主机名优先于预览域名的匹配（§ 13.2）。其余完全一样：预览仍然是另一个 **origin**，读不到 Web UI 的 IndexedDB、cookie 和 service worker，隧道、票据、令牌的校验都不变。

同站之后，预览页里的代码（agent 写的代码和它的依赖；以及这个 hub 上任何一个账号——他可以把指向自己节点的预览链接发给别人打开）多出这些能力：

| 能做的事 | hub 这边 | 同一个域名下的其他站点 |
|---|---|---|
| 给整个可注册域名种 cookie（`Domain=example.com`） | session cookie 和 OAuth 的 state cookie 带 `__Host-` 前缀（§ 2.2），种不出同名的，顶不掉登录态，也伪造不了 OAuth 回调 | 按名字读 cookie 的站点会读到它种的值 |
| 种很多、很大的 cookie | 请求头超过反代或 hub 的上限，这个浏览器打不开 hub，直到清掉这个域名的 cookie。只影响可用性 | 同样打不开 |
| 读发给整个域名的 cookie | hub 不种这样的 cookie（不设 `Domain`） | 别的站点设了 `Domain=example.com` 又没有 `HttpOnly` 的 cookie，它读得到 |
| 发同站请求（`SameSite=Lax` / `Strict` 的 cookie 会跟着发） | 写操作要 `X-Anycon: 1`，hub 不开 CORS，跨 origin 的请求带不上这个头；WebSocket 升级校验 `Origin`。读不到响应 | 只靠 `SameSite` 挡 CSRF 的站点挡不住它 |
| 和 Web UI 共用渲染进程 | 浏览器的进程隔离按站划分，同站的页面可能在同一个进程里，对 Spectre 一类旁路攻击的隔离比跨站弱 | 同左 |

所以同站适合：这个域名下只有 hub（或只有你信得过预览代码的东西），hub 上的账号都是自己人。域名下还有别的重要站点时，用另一个域名，或者 Public Suffix List 里的动态 DNS 子域（[deploy.md § 4](../deploy.md#4-反向代理)）。

## 14. Webhook 入口登记

[公网接收](integrations.md#31-在-hub-登记公网入口)需要独立部署接收服务。hub 主站仅处理入口元数据与授权。以下接口在 `/api/webhook/routes` 下，沿用既有账号、设备认证和写请求要求。

| HTTP 方法及相对路径 | 身份与用途 |
|---|---|
| `GET` | 当前账号列出有效的入口 ID、节点、模式、透传主机名。每页至多 256 条，下一页传 `?after=<末条 ID>` |
| `POST` | 已登记的 daemon 为本节点申请入口，按节点限制数量，透传域名必须匹配运营者的分配 |
| `GET /{id}`、`DELETE /{id}` | daemon 查询或撤销自己的入口 |
| `DELETE /{id}/account` | 已登录账号紧急撤销本账号入口，节点丢失后仍可操作。会放弃积压 |
| `POST /{id}/revocation` | 凭原节点 ID 和入口凭据核实已有的撤销记录，供设备重新配对后清理本地状态。没有撤销或领取权限 |
| `POST /{id}/ticket` | 节点证明路由归属，申请供接收服务查验的短期票据。返回 `bearer` 和剩余有效期 `expires_in_ms`（90 秒），hub 自己记录到期时刻 |
| `POST /{id}/access` | 独立接收服务使用服务凭据核对有效性，执行节点操作时同时验证票据 |

SQLite 和 Postgres 保存相同的登记信息。主站没有平台回调 HTTP 路由。配置变量、域名分配和部署限制见[自建指南](../integrations.md#6-自建-hub-的运营者)。设备信封的 `queue_enabled` 与此功能无关。
