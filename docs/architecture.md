# 架构

本文描述 anycon 的组件划分、运行模式、数据归属、加密模型和 workspace 模型。协议细节见 [protocol.md](protocol.md)，选型理由见 [tech-stack.md](tech-stack.md)。

## 1. 一张图

```
                         ┌───────────────────────────────┐
                         │          anycon-hub           │
                         │  账号 · 设备路由 · 配对/接入   │
                         │  配额计数 · Web UI 静态文件    │
                         │                               │
                         │   不接触会话内容，只见元数据   │
                         └───────┬───────────────┬───────┘
                 出站 WebSocket  │               │  WebSocket
                                 │               │
          ┌──────────────────────┴──┐       ┌────┴─────────────────────┐
          │   anycon daemon          │       │   客户端                  │
          │   (Mac mini / 任意机器)   │ Noise │   Web UI / CLI / SDK      │
          │                          │◄═════►│                           │
          │  会话历史 (SQLite)        │  E2E  │  本地缓存                 │
          │  workspace 扫描           │       │  Noise 静态密钥           │
          │  adapter → agent 进程     │       │                           │
          │  Noise 静态密钥           │       └───────────────────────────┘
          └──────────┬───────────────┘
                     │ spawn
          ┌──────────┴───────────────┐
          │ Claude Code · Codex      │
          │ OpenCode · Pi · 自定义    │
          └──────────────────────────┘
```

**hub 是邮递员，不是中间人。** 它知道信从哪来到哪去，不知道信里写了什么。前提是你用的客户端代码没被它动过：CLI / SDK 的代码是你自己装的，而 Web UI 的代码恰好由 hub 下发，这一点在 [§ 5.6](#56-威胁模型) 里单独讲。

## 2. 组件

### 2.1 `anycon-hub`

单个 Rust 二进制，职责刻意压到最少：

| 职责 | 说明 |
|---|---|
| 账号 | 登录（token / 邮箱验证码 / GitHub / Google；passkey 见 [roadmap](roadmap.md)）、身份关联、邀请（`single`）、设备列表、账号删除、管理员（§ 3）：账号详情、停用 / 恢复、单独配额、踢掉浏览器会话、吊销设备（[ADR-67](decisions.md#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)） |
| 设备路由 | 维护「设备 ID → 当前 WebSocket 连接」映射，转发信封 |
| 离线处理 | 目标设备离线时丢弃信封并通知发送方。可选开启密文队列暂存，默认关闭 |
| 配对撮合 | 按 `match_id`（短码的哈希；hub 看不到短码本身）把两个待配对的连接接到一起，之后只转发 |
| 接入撮合 | 已登录账号的设备请求接入本账号的某台 daemon 时，确认归属后把两条连接接到一起，之后只转发；能不能接入由 daemon 验证（§ 5.2.1） |
| 通知 | 把 `notify` 信封的类别转成 Web Push |
| 配额 | `multi` 里按账号限制设备数、daemon 数、在线连接数和每日配对次数，只数元数据；默认值来自配置，管理员可以给单个账号单独设。不限会话流量；预览流量按账号限速 |
| 静态文件 | 嵌入的 Web UI。**浏览器运行的就是 hub 下发的这份代码**，见 § 5.6 |
| 预览 | 配了预览域名时：在 `<label>.<预览域名>` 上提供预览运行时（另一份嵌入的前端），签发预览令牌，把预览连接的密文转给对应的 daemon（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)） |

hub **不**做：解析消息内容、存会话历史、存附件、搜索、运行 agent。

### 2.2 `anycon`（daemon + CLI）

同一个二进制，`anycon daemon` 启动守护进程，其余子命令是 CLI。跑在用户自己的机器上。

| 职责 | 说明 |
|---|---|
| 连接 | 对 hub 保持一条出站 WebSocket，心跳、指数退避重连、睡眠唤醒恢复 |
| 密钥 | 持有自己的 Noise 静态密钥和所有已配对客户端的公钥 |
| 接入 | 验证账号内接入（扫码批准、接入码、节点口令），自己限制在线猜测（§ 5.2.1） |
| 会话存储 | SQLite（WAL），会话、消息、附件、FTS5 搜索索引 |
| workspace | 扫描根目录，一级子文件夹即项目；fs watch 根目录；新建/克隆/重命名/回收站 |
| 会话管理 | 创建、恢复、取消、并发上限 |
| adapter | 拉起 agent 进程，把 agent 的事件流翻译成协议事件，把用户输入和权限答复送回去 |
| 审计 | 本地记录谁通过哪个设备做了什么 |
| 预览 | 给已配对设备签发预览票据；接受预览页的 Noise 隧道，把里面的 HTTP / WebSocket 转给本机允许的端口，或者自己用项目目录里的文件回答（目录预览，[ADR-62](decisions.md#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)）（[spec/daemon.md § 19](spec/daemon.md#19-预览)） |
| 本地直连 | 开启后在 `127.0.0.1` 的 18900–18909 里监听，同一台机器上的浏览器直接连它、走同样的 Noise IK，不经 hub（[ADR-80](decisions.md#adr-80-本地直连web-ui-经回环地址直接连本机的-daemon)，[spec/daemon.md § 28](spec/daemon.md#28-本地直连)） |
| 镜像 | 两个角色，各有一个开关（缺省都开，但要人建立连接、再由有 agent 的那一边开放范围才用得上）。项目所在的节点：持有一个 `mirror` 种类的设备身份去连有 agent 的节点，把那边的 agent 登记成本节点的 agent，在会话的工作目录里执行它发起的文件和命令操作，按会话的权限模式放行或问人。有 agent 的节点：按范围替镜像设备拉起 agent 进程，关掉它内置的文件和命令工具，把工具调用转给对方（[ADR-79](decisions.md#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行)，[spec/daemon.md § 29](spec/daemon.md#29-镜像)） |
| 服务 | `anycon service install` 注册 launchd / systemd / Windows 计划任务（[ADR-42](decisions.md#adr-42-windows命名管道job-object计划任务)） |
| 更新和回滚 | 缺省每天查一次，机器可关闭；检查开着时，已配对设备也可以请求立即检查（`node.update_check`，每分钟最多一次）。`anycon update` 可显式检查及安装，安装脚本版可以在空闲时更新，自动安装缺省关。来源证明和启动监督见 [spec/daemon.md § 24](spec/daemon.md#24-更新检查)，信任边界见 § 5.6 |

### 2.3 客户端

- **Web UI**：React SPA，嵌在 hub 里，由 hub 下发给浏览器。自己管理 WebSocket 和状态层，只和 `packages/protocol` 共享类型与编解码，不依赖 `@anycon/sdk`。因为代码来自 hub，它的信任基础是「你信任这个 hub 的运营者」，CLI / SDK 没有这个前提（§ 5.6）
- **预览运行时**：预览 origin（`<label>.<预览域名>`）上的引导页、service worker 和 shim，同样由 hub 下发，但和 Web UI 分开构建、跑在另一个 origin 上：预览的是 agent 写的任意代码，不能和 Web UI 同 origin（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)）。`multi` 里预览域名必须是另一个可注册域名；`single` 允许和 hub 同站，由部署者自己权衡（[ADR-66](decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀））
- **CLI**：`anycon send`、`anycon ls`、`anycon attach` 等，走和 Web 同一套协议
- **TS SDK / Python SDK**：两个方向——作为客户端调用节点，或把自定义 agent 注册为节点。v0.1 只有 TS SDK 的客户端方向（[roadmap](roadmap.md)）

所有客户端都要配置 hub 地址，没有默认值（`multi` 模式已经实现；公共 hub 在 https://hub.anycon.ai）。

### 2.4 `crates/crypto`

Noise 握手和对称加密的唯一实现。编译成三种产物：

- Rust crate，daemon 和 CLI 直接用
- wasm，Web UI 和 TS SDK 用
- Python wheel（PyO3，abi3），Python SDK 用（v0.1.x）

三端一份实现，握手永远对得上。

### 2.5 `crates/protocol`

协议类型的唯一真源。用 `schemars` 导出 JSON Schema，再生成 TS 类型（pydantic 模型在 v0.1.x）。生成产物提交进仓库，CI 校验是否与源码一致。

## 3. 运行模式

一个 hub 二进制，两种模式，用配置（`ANYCON_MODE`）切换。两种模式都已实现；登录方式是 token（仅 `single`）、邮箱验证码、GitHub、Google，按配置启用，passkey 见 [roadmap](roadmap.md)。**数据模型从第一天就是 账号 → 设备 → 会话 的多租户形态**，`single` 模式只是恰好只有一个账号。

| | `single`（自建默认） | `multi`（公共 hub 用的配置） |
|---|---|---|
| 注册 | 关闭；管理员用 bootstrap token 登录（首次启动生成并打印，或 `ANYCON_ADMIN_TOKEN`） | 开放，第一次邮箱验证码或 OAuth 登录就创建账号 |
| 加人 | 管理员生成邀请链接 | 自助注册，没有邀请 |
| 登录方式 | token；配置了 SMTP / OAuth 后同样可用邮箱验证码（只给已绑定邮箱的账号）、GitHub、Google（新用户要凭邀请） | 邮箱验证码、GitHub、Google（按配置）。**不提供 token，没有密码** |
| 配额 | 不启用 | 启用：每个账号的设备数、daemon 数、在线连接数、每日配对次数（`ANYCON_QUOTA_*` 是默认值，默认 10 / 3 / 10 / 20；管理员可以给单个账号单独设） |
| 管理员 | bootstrap 管理员，加上被授予的 | `ANYCON_ADMIN_EMAILS` 里的邮箱，加上被授予的 |
| 数据库 | SQLite（默认），或 Postgres（`ANYCON_DATABASE_URL`） | SQLite（默认），或 Postgres（[ADR-12](decisions.md#adr-12-sqlx-双后端trait-抽象)） |
| E2E | 启用 | 启用 |

两种模式跑同一份 release，不存在「官方特供分支」。登录方式由配置决定（有没有配 SMTP、有没有配 OAuth provider），不由模式决定；模式只管几件事：注册是否开放（邀请是否存在）、配额是否启用、是否允许 token 登录、管理员从哪来。已有的 `single` 数据库可以直接切到 `multi`（token 和邀请登录停止工作，其余数据不变）。见 [ADR-22](decisions.md#adr-22-账号登录方式与身份模型)、[ADR-23](decisions.md#adr-23-token-登录与局域网双-origin)、[ADR-40](decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)。没有密码，没有二次验证：账号权限很小（§ 5.6），不值得为它背一套密码和 TOTP。（节点口令是 daemon 自己的门，不是账号密码，hub 不经手，见 § 5.2.1。）

### 3.1 登录方式

账号登录主要发生在 Web UI。CLI 只在账号内接入（§ 5.2.1）时临时登录一次（邮箱验证码，`single` 模式也可以用 token），登录态只在内存里，接入结束就退出；之后和以前一样是持设备 token 的设备。SDK 不登录账号，通过配对拿到设备 token（见 § 5.2）。

| 方式 | 说明 | 可用条件 | 局域网 http 下 |
|---|---|---|---|
| token | 粘一次换长期 session cookie。bootstrap token 来自 `ANYCON_ADMIN_TOKEN`，或首次启动自动生成、写入 `/data/admin-token` 并打印到日志；账号设置里可为任何账号再生成，只展示一次，库里存哈希。丢了 passkey 时改环境变量重启就是恢复出口 | 仅 `single` 模式 | 可用 |
| passkey | WebAuthn，免密。用其他方式登录后在设置里绑定，之后作为日常登录 | https 域名 | 不可用：WebAuthn 要求安全上下文，RP ID 不能是 IP |
| 邮箱验证码 | 6 位数字码发到邮箱，10 分钟有效，错 5 次作废；同一邮箱 60 秒内只发一次，按 IP 和邮箱双重限速。`single` 模式只给**已在账号设置里绑定了邮箱**的账号用，不能用邮箱注册（[ADR-37](decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)）；`multi` 对任何邮箱发码，验证通过时没有账号就以这个邮箱建号 | 配置了 SMTP | 可用 |
| GitHub | OAuth 授权码流程 + PKCE + `state`，scope `read:user user:email`，用 `/user/emails` 取已验证的主邮箱（读不到就当没有） | 配置了 GitHub OAuth app | 不可用：回调只回公网域名，登录页的按钮禁用 |
| Google | OIDC 授权码流程 + PKCE + `state`，scope `openid email profile`，用 access token 调 userinfo（不解析 `id_token`），信任其中的 `email_verified` | 配置了 Google OAuth client | 不可用：同上 |

未配置的方式在登录页不显示。`multi` 模式若既没配 SMTP 也没配任何 OAuth provider，hub 启动时直接报错，因为没有任何人能登录。

Web 登录会话是随机 token 存库，`HttpOnly; SameSite=Lax` cookie，`Secure` 在 `ANYCON_PUBLIC_URL` 是 https 时始终带，否则按请求是否 https（可信代理的 `X-Forwarded-Proto`）决定，不设 `Domain`。不用 JWT（理由见 [tech-stack.md](tech-stack.md)）。

### 3.2 账号与身份

一个账号可以挂多个登录身份：

```
account
  ├── email?           已验证、唯一。可以没有：single 里只用 token 的账号，multi 里 provider 没给出已验证邮箱的 OAuth 账号
  ├── tokens[]         登录 token 的哈希 + 标签，可多个，仅 single；bootstrap token 来自配置，不在库里
  ├── passkeys[]       WebAuthn credential，可多个（尚未实现）
  └── identities[]     { provider: github | google, subject: provider 的稳定用户 ID }，每个 provider 最多一个
```

关联规则（[ADR-40](decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)）：

- OAuth 登录按 `(provider, subject)` 匹配，**不按邮箱或用户名**——这两个都可以改
- 没匹配到身份时，**只有 provider 声明已验证的邮箱**才参与：它等于某个账号的邮箱 → 把身份关联到那个账号并登录（该账号在这个 provider 已经有另一个身份 → 失败，`already_linked`）。**没有、未验证或读不到的邮箱，从不用来匹配账号，也从不写成账号的邮箱**——否则别人在 provider 那边挂一个你的邮箱、不验证就能冒领你的账号，是经典的账号接管。想把这样的身份加到已有账号：先登录那个账号，再在设置里关联（关联不碰账号的邮箱）
- 邮箱也不匹配 → `multi` 创建新账号（邮箱 = 已验证的邮箱，没有就没邮箱），`single` 要求邀请链接：邀请链接落到登录页，页面上的 OAuth 按钮带着邀请码，hub 在同一个事务里建账号、绑身份、兑换邀请；没有邀请码 → `registration_closed`
- 在设置里关联：身份已经在别的账号上 → `identity_taken`；本账号在这个 provider 已经有别的身份 → `already_linked`。一个账号在一个 provider 最多一个身份
- 邮箱验证码：`multi` 对任何邮箱发码，验证通过时邮箱没有账号就建一个；`single` 只给已绑定邮箱的账号
- 用户可在设置里增删身份、换邮箱（新邮箱要验证）；最后一种登录方式不能删。只有 hub 现在配置了的方式才算登录方式——某个 provider 后来从配置里拿掉了，留在库里的身份不再算
- 邀请链接不绑定登录方式，受邀者用任一已配置的方式完成注册
- 账号可以被自己删除（要求 10 分钟内登录过），也可以被管理员删除：设备记录、配对、身份、审计行都从 hub 删掉，只留一条没有 IP 的 `account_deleted`；节点上的会话历史不受影响（[spec/hub.md § 2.6](spec/hub.md#26-账号删除)）

### 3.3 局域网与公网：两个 origin

hub 跑在家里时的典型用法：家里走 `http://192.168.1.10:8900`，出门走 `https://hub.your-domain.com`。浏览器把它们当成两个毫无关系的站点，hub 能处理一部分，另一部分是同源策略决定的，绕不过去。

hub 这边：

- cookie 的 `Secure` 按请求协议决定（`ANYCON_PUBLIC_URL` 是 https 时始终带），不设 `Domain`，各 origin 各自登录一次。带 `Secure` 时名字有 `__Host-` 前缀，同一个可注册域名下别的子域种不出同名的 cookie（[ADR-66](decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀））
- WebSocket 的 Origin 校验接受 `ANYCON_PUBLIC_URL` 和请求自身的 Host。Host 只用于这个校验、cookie 属性，以及 OAuth `start` 判断请求是不是来自公网地址（不是就 302 到 `ANYCON_PUBLIC_URL` 上的同一路径，目标只由配置的公网地址拼出），**不用于生成任何链接**，避免 Host 头投毒。所以反代要把原始 `Host` 传给 hub（[deploy.md § 4](deploy.md#4-反向代理)）
- 私有网段（RFC 1918）和 localhost 的 http 请求自动放行，不需要配置项
- `ANYCON_PUBLIC_URL` 仍是公网域名：OAuth 回调、配对链接、WebAuthn RP ID 只用它

浏览器那边，hub 改不了：

- **IndexedDB 按 origin 隔离**。Web 客户端的 Noise 静态密钥和本地缓存都在里面，所以同一个浏览器在两个 origin 上是两台设备，要配对两次，设备列表里出现两条。设备名要带上 origin 以便区分
- GitHub、Google（以及将来的 passkey）只在 https 公网域名可用，局域网上用 token（`single`）或邮箱验证码
- PWA 安装和 Web Push 订阅按 origin，各自一份

**推荐家里也用公网域名**，一个 origin 一切自然；手机在家连 wifi 时直接用公网域名即可，经隧道绕一圈几十毫秒。局域网 IP 适合三种情况：没有公网域名、断网、首次设置。

## 4. 数据归属

这是整个设计的核心表格：

| 数据 | hub | daemon | 客户端设备 |
|---|---|---|---|
| 账号（邮箱、OAuth 身份 ID、passkey 公钥、登录 token 哈希）、设备列表、路由表 | ✅ | — | — |
| 离线暂存的密文（仅当开启队列） | ✅ 密文 | — | — |
| 配额用量（设备数、连接数）、连接审计（元数据） | ✅ | — | — |
| 会话历史、消息、附件 | ❌ | ✅ SQLite | 本地缓存（IndexedDB，明文） |
| 原生会话列表 | 只转发密文 | 读本机 agent 的记录，生成标题、预览和时间 | 请求列表的设备可见，完整原生文件留在节点 |
| 搜索索引 | ❌ | ✅ FTS5 | — |
| 清单（待办的标题、正文、状态、来源，以及派发时记下的各轮结果——agent 一轮结束时的最后一段话，≤ 4 KiB；[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)） | ❌ | ✅ SQLite（明文，每个节点一份） | 本地缓存（明文） |
| 周期项的跨次状态（模板上的「键 → 值」表，多半由派出的会话里的 agent 写；[ADR-65](decisions.md#adr-65-周期项的跨次状态模板上一张键值表agent-经-cli-读写)） | ❌ | ✅ SQLite（明文，跟着模板，删模板时一起删） | 打开时读取，不长期缓存 |
| Noise 静态密钥 | ❌ | ✅ 自己的 + 已配对客户端公钥 | ✅ 自己的 |
| 节点口令（只存 Argon2id 派生值）、接入失败计数 | ❌ | ✅ | ❌ 不保存 |
| 明文内容 | ❌ 不接触（前提见 § 5.6：客户端代码未被 hub 篡改） | ✅ | ✅ |
| Web 客户端代码（JS / wasm） | ✅ 下发 | — | 浏览器执行；能读到该 origin 下的私钥和明文缓存 |
| 预览（ADR-39、ADR-62） | label → 节点、令牌哈希 | label → 端口或项目目录、票据（含密钥） | 预览 origin 的 IndexedDB 里存着令牌和票据；dev server 的内容和目录预览的文件只在隧道两端 |
| 镜像（[ADR-79](decisions.md#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行)） | 只转发密文；多一条「镜像设备和有 agent 的节点配了对」的设备记录 | 项目所在的节点：镜像设备的密钥、连接表、会话历史（和别的会话一样）。有 agent 的节点：每条连接的范围、运行记录（运行 id、agent、续接句柄）和每日轮数，没有会话历史；但 agent 自己的会话记录在这台机器上，里面有项目那边读到的文件、命令输出和用户消息，由 agent 管，anycon 不删 | 和别的会话一样 |

**推论：**

- hub 数据库泄露 = 泄露「账号邮箱、谁有几台设备、什么时候在线、流量多少」，每台设备最近一次被看到时的 IP 前缀（IPv4 /24、IPv6 /48，大致能定位到网络运营商和地区，定位不到具体的机器；浏览器登录会话和审计记录里也有同样格式的前缀），以及关联的 GitHub / Google 账号的稳定用户 ID（能对上公开的 GitHub 资料）；另有 30 天的趋势采样（`hub_samples`：在线数、账号数、设备数和几个计数器的增量，只有总量，没有账号、设备和 IP），没有任何对话内容、代码、密钥。passkey 存的是公钥，OAuth 不存 token、用户名和头像
- daemon 的数据目录是会话历史的**唯一副本**，备份是用户自己的事：复制整个数据目录，或者用 `anycon export` 把会话历史（含附件）导出成一个 zip、`anycon import` 导入这台或另一台 daemon（本机命令，不经 hub；zip 里是明文内容，不含密钥和配对设备，[spec/daemon.md § 20](spec/daemon.md#20-导出文件格式anycon-export--import)）
- daemon 离线时，客户端只能看到本地缓存过的历史，看不到全部。这是刻意接受的代价
- 客户端本地缓存是明文，在用户自己的设备上，这是合理的

**hub 对 payload 的纪律**：外层信封之外的所有字节都是不透明 blob。不解析、不索引、不写日志。这条纪律是整个隐私承诺的基础。

**hub 能看到的元数据**（说「hub 看不到内容」时，指的是这张清单之外的东西）：账号标识（显示名；绑定的或 OAuth 提供方验证过的邮箱；关联的 OAuth 身份——只有提供方名和它的稳定用户 ID，不存用户名、头像和 access token）、账号的配额用量和单独设的配额、账号是否被停用（以及停用它的管理员写的备注，只有管理员看得到）、每台设备的 id / 名称 / 类型 / 平台 / 版本 / origin、谁和谁配对、什么时候在线（每台设备和每个账号最近一次被看到的时间）、来自哪个 IP（完整 IP 只在 hub 内存里，给连接本身和限速用；库里存的是前缀：每台设备最近一次被看到的时间和那时的 IP 前缀，在线期间每 10 分钟刷新、只留最近一次，随设备记录保留到账号被删除，[spec/hub.md § 5](spec/hub.md#5-设备与设备-token)；浏览器登录会话和审计记录里也是 IP 前缀）；每个信封的 `from` / `to` / `kind` / `seq` / 大小 / 时间；`notify` 信封明文的 `category` 和不透明的 `session_id`；账号绑定的邮箱、每台浏览器的推送订阅（推送服务的 endpoint 和加密公钥）、通知偏好（[ADR-37](decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)）；预览（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)）：每台节点有哪些预览 label（不知道对应哪个端口）、谁什么时候申请了预览令牌、预览连接什么时候连上断开以及它们的流量。配对时 hub 只见到 `match_id`，且不记录。接入时 hub 见到谁在什么时候对哪台节点发起、有没有完成，见不到接入码、节点口令和二维码里的密钥。流量大小和时间模式本身也是信息，anycon 不做流量混淆。

## 5. 加密模型

### 5.1 密钥

每个 daemon 和每个客户端设备各有一对 Noise 静态密钥（X25519）。

- daemon：存在数据目录，文件权限 0600（Windows 没有权限位：数据目录设受保护的 DACL，只有当前用户、SYSTEM 和 Administrators 能访问，文件继承它）
- Web：IndexedDB，按 origin 隔离（见 § 3.3）
- CLI / SDK：各自的配置目录

**没有账号级密钥，没有恢复短语，没有跨设备密钥同步。** 密钥持有方是 daemon，客户端设备全丢了就在 daemon 所在机器上重新 `anycon pair`；设过节点口令的话，在任何设备上登录账号、用口令接入也行（§ 5.2.1）。历史仍在。

### 5.2 配对（首次）

1. 在 daemon 机器上 `anycon pair`，或在任一已配对客户端上点「添加设备」，daemon **在本地**生成一个短码（默认 16 位，如 `7K3P-Q2MX-4FWD-H8RT`，约 79 bit 熵，5 分钟有效；`anycon pair --short` 给 8 位、约 40 bit，只适合在自建 hub 上手输）。短码**从不发给 hub**
2. 新客户端输入短码，或打开 `https://<hub>/pair#code=…` 链接（短码在 URL fragment 里，浏览器不会把它发给 hub，反代的访问日志里也没有；未登录时的跳转也只把它留在浏览器本地）。两端各自对短码做一次 Argon2id（64 MiB、3 轮，约 0.1–1 s），输出的一半是 `match_id`、另一半是 PSK。hub 只凭 `match_id` 把两条连接撮合到一起，之后只做转发
3. 两端执行 **Noise XX + PSK**：XX 模式带内交换静态公钥；PSK 来自上一步。hub 手里只有 `match_id`，没有短码，不猜中短码就做不了中间人
4. 握手成功、hub 发出 `pair_done` 之后，daemon 经刚建立的加密传输再发一条 `pair.ack`（daemon 与新设备的正式 id、节点名、公钥指纹）。新客户端校验这些都与自己看到的一致才落盘，30 秒内没收到就失败、不落盘。hub 能伪造 `pair_done`，伪造不了 `pair.ack`
5. 双方记住对方静态公钥。hub 记录「设备 A 和设备 B 已配对」用于路由，但不持有任何密钥。已有同 id 的节点但公钥不同时，新客户端拒绝覆盖并提示

**残余风险（[ADR-29](decisions.md#adr-29-短码不经过-hub)）**：PSK 的熵就是短码的熵，而 `match_id` 是短码的确定函数、hub 在配对开始时就拿到它。恶意 hub 可以**离线**穷举短码直到 `match_id` 对上，猜中就有 PSK，就能对这次配对做完整的中间人（`pair.ack` 挡不住：它用的就是那把 PSK）；它甚至可以提前为所有 8 位短码预计算一张表。Argon2id 让每次猜测都要 64 MiB 内存和约 0.1 s，8 位短码的全空间约 2^40 次，一张 GPU 量级是数年；16 位（2^79）不可行。因此：

- 经**自己的 hub** 配对（自建）：没有这个威胁，`--short` 的 8 位短码也够用
- 经**不信任的 hub**（比如公共 hub）配对：用默认的 16 位短码（链接、二维码、Web「添加设备」都是它）。不要用 `--short`
- 被动窃听者（拿不到临时私钥）不能用握手记录验证猜测；这个风险只针对主动的 hub
- 彻底消除要换成 PAKE。[ADR-36](decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门) 为账号内接入引入了 CPace（§ 5.2.1），之后由 6 位接入码取代 `--short`，这条残余风险随 8 位短码一起去掉

在线猜测（往 hub 上不停 `pair_join`）受 hub 限速（10 次 / 分钟 / IP）和短码一次性、5 分钟有效约束。

### 5.2.1 账号内接入

短码配对要求手边有 daemon 机器或一台已配对设备。公共 hub 的用法是随时随地换设备，所以另有一条路（[ADR-36](decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)）：**登录账号 → 看到自己名下的节点 → 解锁其中一台**。原则是两层各自验证：

- **账号**由 hub 验证，只决定请求能不能送到这台 daemon 门口。账号登录本身不授予任何节点的访问权
- **能不能成为这台 daemon 的设备**由 daemon 验证。hub 不经手任何秘密

解锁有三种方法，选一种：

| 方法 | 用户做什么 | 秘密 | 适用 |
|---|---|---|---|
| 扫码批准 | 新设备显示二维码，用已配对的手机在 Web UI 里扫一下，确认 | 新设备生成的 256 bit 随机数，在二维码里，经已配对设备的加密通道交给 daemon | 手机在手边 |
| 接入码 | 新设备点「请求批准」；已配对设备收到推送，点批准后显示 6 位码；在新设备上输入。也可以在已配对设备上「添加设备」时直接生成 | daemon 生成的 6 位一次性码，只交给批准的那台设备 | 手机在手边但不方便扫码 |
| 节点口令 | 输入给这台节点设的口令 | 口令；daemon 只存 Argon2id 派生值 | 手边什么已配对设备都没有 |

三种方法的握手后半段都是 § 5.2 的 Noise XX + PSK 和 `pair.ack`，只差 PSK 的来源：扫码批准直接用二维码里的随机数；接入码和节点口令是低熵秘密，双方先跑一轮 **CPace**（PAKE），输出当 PSK。PAKE 的性质是：hub 即使主动参与，每次在线交互至多验证一个猜测，拿不到能离线穷举的东西；而在线猜几次由 **daemon** 决定——接入码每个最多 3 次，节点口令连续失败满 3 次后指数退避、连续 10 次停用，要在本机或已配对设备上重新启用。每次接入成功、口令连续失败、被锁定、口令被改动，所有已配对设备都会收到通知。

节点口令默认没有。`anycon init` 结束时和 Web 的 `/setup` 向导配对完成后都会提示设置，之后在本机 `anycon passwd` 或已配对设备上改（节点已经有口令时，远程改 / 清除要带当前口令）。它同时是**主人确认**：已配对设备远程放宽节点配置要带它，而且只有在节点本机设的口令才算数（[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)，§ 5.6）。它不是账号密码，客户端也从不保存它。

不能用接入的场景：daemon 的首次身份（还不属于任何账号，第一台设备只能在机器旁边配），以及不登录账号的 SDK。这两种仍走 § 5.2 的短码。

### 5.3 重连

已配对的双方用 **Noise IK**，一个往返建立会话。每次 WebSocket 重连都重新握手，前向安全。

### 5.4 多 daemon

客户端和每台 daemon 单独配对，UI 按节点展示。

### 5.5 吊销

从任一已配对设备吊销另一台设备：

- daemon 删掉该设备公钥 → 该设备再也握不上手
- hub 删掉该设备路由 → 它的连接被断开

两边都要删，缺一个都不干净。daemon 换机器或重装时旧密钥作废，所有客户端需重新配对，UI 要明确提示。没有恢复数据目录的重装机器是一台新节点（新的 DeviceId），旧节点不会再上线：在 Web UI 节点设置的「关于」里移除它（hub 吊销 + 本浏览器忘记，离线也能做，[spec/web.md § 4.8](spec/web.md#48-节点设置-nnodesettings)）。旧节点的会话历史只在它的数据目录里（§ 4），没有备份（数据目录，或 `anycon export` 的 zip）就找不回来。

被吊销的客户端再次连接会看到「需要重新配对」；它用新短码配对或重新接入（§ 5.2.1）即可（daemon 的公钥没变时，客户端那份旧的节点记录被原样复用，不算「公钥冲突」）。浏览器上有两种退出：**退出登录**只清内存里的登录态，本地的 Noise 私钥、device token 和明文缓存**保留**在 IndexedDB 里；**退出并移除本设备**会先吊销这台设备（hub 和 daemon 两边），再清空 IndexedDB。公用 / 借来的电脑用后者。

### 5.6 威胁模型

先说结论，避免过度解读「端到端加密」：

- E2E 保护的是**会话内容在 hub 上不可见、转发过程中不可改**。hub 看得到元数据（§ 4）
- **Web UI 的代码由 hub 下发**，所以用 Web UI 的人信任的是「这个 hub 的运营者不会下发恶意代码」。用 CLI / SDK 没有这个前提
- 配对经不信任的 hub 时，8 位短码（`--short`）有被 hub 离线穷举的残余风险（§ 5.2），用默认的 16 位

daemon 自己发起的网络请求包括连接 hub、替用户执行的操作（如克隆仓库和用 `gh` 查询 PR 状态）、向 anycon.ai 检查更新、安装更新时下载 GitHub 资产，以及向配置的 `api` 判断后端发请求。agent 自己的网络请求另计。

| 威胁 | 防护 / 现状 |
|---|---|
| hub 运营者窥探会话内容 | E2E：Noise 密钥只在 daemon 和客户端手里，hub 无密钥；节点清单的标题和正文（`todo.*`）也是用户内容，和会话内容一样只在这条通道里走，hub 只看到消息大小和时间这类元数据（§ 4）。**限定**：用 Web UI 时见下一行 |
| 流程无人值守（[daemon.md § 30](spec/daemon.md#30-流程)） | 人开始运行之后，daemon 按保存的定义在运行专用的 worktree 里启动 agent，并在运行分支上提交检查点。daemon 不执行 push。agent 的 `no_push` 角色护栏缺省开启；要允许 push 或使用没有这道护栏的 agent，开始请求必须明确给该角色 `no_push: false`。命令模式护栏依赖 agent 的审批。声明的上游输出可以进入下游的提示，review gate 可让人先修改和放行列表。流程和运行的内容经 Noise 传输，hub 只看到元数据。`flow_waiting` 只带类别和 `todo_<id>`，无流程名、步骤或暂停原因。 |
| 流程的 `check` 步骤（[daemon.md § 30.17](spec/daemon.md#3017-check-步骤)） | **daemon 直接执行一条命令，不经过 agent 的权限审批。** 命令只能在节点所在的机器上经本机 CLI 定义（`local.flow_check_set`，经 hub 来的连接没有这个方法，带节点口令也不行，同 `agents.<id>.command`，[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认) 第 1 条），按项目名存在节点的库里；流程的定义里只有名字。执行时不经过 shell，工作目录是运行的 worktree，环境是 daemon 的环境（含登录 shell 解析出的变量），带超时，结束后 daemon 把工作区恢复到命令开始时的提交。**已配对设备定义不了命令，却可以开始一个带 `check` 的运行，让其中的 agent 改测试或构建脚本，再由这条命令去执行**：这一步以 daemon 用户的权限运行，不在 agent 自己的沙箱里，也不经过它的审查器。定义一条检查命令就是机器主人接受这一点；不定义，这条路径不存在。已配对设备读得到命令行（`flow.checks`），所以命令行里不该有密钥。命令输出的末尾（≤ 8 KiB）存在节点上，可以作为数据进入下游步骤的提示，是一条注入路径。「只能在机器上定义」对本机进程是护栏，不是边界：自报 `mcp` 的连接被拒绝、CLI 在 anycon 拉起的 agent 里拒绝执行，但有 shell 的 agent 可以绕开。定义跟着项目名而不是目录：经 anycon 改名、移走、解除关联项目时一起删掉，在文件系统里直接换掉目录的 daemon 不知道 |
| 流程的 `judge` 步骤和起草（[daemon.md § 30.18](spec/daemon.md#3018-judge-步骤)、[§ 30.19](spec/daemon.md#3019-起草)） | **内容交给节点配置的判断后端。** `judge` 步骤发送清单项的标题和正文、当前条目、它引用的上游输出和流程里人写的问题；起草发送人写的描述、可用 agent 的名字和所选项目上检查命令的名字（不带命令行）。`api` 后端由 daemon 经 HTTPS 直接发给配置的模型服务，不经 hub；`agent` 后端交给那个 agent 的 CLI（同 [daemon.md § 25.4](spec/daemon.md#254-威胁模型)）。`judge` 的回答只能是这一步声明的几个值之一，外加一句理由；它不能加步骤、改结构或改上限。上游 agent 的输出进了它的输入：被注入的指令最多让它选错一个值、写一段带着注入文字的理由（理由可以被下游步骤作为数据引用）；后端是 Codex 时，它在只读沙箱里还能读这台机器上的文件并写进理由里。起草出来的定义经校验后只返回给发起的那条连接，**不保存**，人看过、保存之后才有这份流程。调用计入 `judge.daily_calls`，和 Twin 的分拣、规则的提炼共用。提问形式的 gate 里人写的回答存在节点上，标成用户写的内容进入后面步骤的提示。这些请求和结果在设备和节点之间经 Noise 传输，hub 只看到元数据 |
| 列出终端会话 | 发现终端会话时，daemon 有上限地扫描本机 Claude Code 的会话文件，核对项目目录并提取可用的标题和短预览。Codex 和 ACP 由 daemon 启动的本机查询进程返回标题，Codex 还可返回第一条用户消息的开头。原生记录留在节点。daemon 不把标题和预览写进日志。已配对设备的远程请求走端到端加密的 Noise 通道，hub 只看到传输元数据。本机 CLI 经操作系统保护的本机 socket（Windows 上是命名管道）收结果，无需配对，也不走 Noise。Twin 设备不能读列表。 |
| Claude Code 的文件检查点 | Claude Code 的文件检查点缺省开启。Claude Code 在本机配置目录保存编辑前的文件副本，并决定保留期。Anycon 不传输这些备份，也不将它们纳入 ZIP。可以在会话设置关闭「File checkpoints」，或在节点配置里用 `agents.claude-code.default_options.file_checkpoints = false` 修改默认值。关闭后，Anycon 拉起 Claude Code 时省去 `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING` 环境变量。如果 Claude Code 自己的 `settings.json` 启用了检查点，仍会产生备份。已有备份会保留。 |
| **hub 运营者（或入侵者）下发恶意 Web 代码** | **协议层无法防护**，见下面「Web 客户端代码的信任问题」。缓解：自建 hub；敏感场景用 CLI / SDK；CSP；钉发布版本。 |
| hub 被入侵 / 数据库泄露 | 同上，只泄露元数据；被入侵的 hub 同样能下发恶意 Web 代码 |
| hub 在配对时做中间人 | 短码由 daemon 本地生成、不经 hub；`match_id` 和 PSK 由短码经 Argon2id 派生，hub 只拿到 `match_id`；新客户端要等经加密传输送达的 `pair.ack` 才落盘。残余：hub 可以拿 `match_id` 离线穷举短码，Argon2id 把 8 位短码的代价推到数年 GPU、16 位不可行；经不信任的 hub 配对不要用 `--short` |
| hub 在配对时只伪造 `pair_done`（不知道短码） | 新客户端得不到匹配的 `pair.ack`，配对失败且不落盘；已有节点的公钥不会被静默覆盖 |
| hub 在接入时做中间人，或猜接入码 / 节点口令 | 扫码批准的 PSK 是 256 bit 随机数，不经 hub。接入码和节点口令走 CPace：hub 每次在线交互至多验证一个猜测，没有可离线穷举的东西；猜几次由 daemon 定（接入码每个 3 次；口令连续失败 3 次后指数退避，连续 10 次停用；口令接入的每次尝试同时计入主人确认的失败计数，两边共用一套退避，所以靠口令接入猜口令也绕不开它）。hub 的限速只防滥用，不是这里的边界 |
| 诱导用户批准攻击者的设备 | 接入请求里新设备自报的名称和平台未经认证，批准界面写明「只批准你眼前这台设备」；接入码只显示在批准的那台设备上，提示「不要告诉任何人」；二维码内容不是链接，只有 Web UI 内的扫码能读，做不成「点链接就批准」 |
| 节点口令泄露（公共 hub 的 Web UI、钓鱼页面） | Web UI 里输入的口令，hub 下发的 JS 能拿到——和设备私钥同一个信任前提（下面「Web 客户端代码的信任问题」）。口令挡不住钓鱼，同步 passkey 接入（路线图）才防。客户端不保存口令；怀疑泄露就改口令，每次接入成功都有通知。口令也是主人确认用的：同一个前提适用——Web UI 里输入它来放宽节点配置时，hub 下发的 JS 看得到，主人确认防不了下发恶意 Web 代码的 hub（它只防持有已配对设备、但不知道口令的人经配置类 RPC 放宽节点配置）|
| 压缩后的消息大小侧信道 | 大 RPC 消息先压缩再加密。hub 和网络路径上的观察者仍看得到消息大小；压缩后的大小既取决于明文长度，也取决于内容的可压缩程度。agent 的输出会受它读取的内容影响，因此能同时往会话放入文字并观察大小的人，原则上可能推断同一消息里的其他文字。缓解措施是每条消息独立压缩、不跨消息共享字典，且小消息不压缩；残余风险已知并接受。dev-server 预览隧道已有在 Noise 通道内 gzip 响应体的行为，具有相同的大小侧信道性质。 |
| 被动网络窃听 | TLS（用户反代）+ Noise 双层 |
| 客户端设备丢失 / 公用电脑 | 从其他设备吊销。浏览器里的 Noise 私钥、device token、会话缓存和清单缓存（清单项的标题和正文，以及还没送达的待发改动）是**明文**放在 IndexedDB 的，暴露面和会话缓存一样，「退出登录」不删它们；公用电脑要用「退出并移除本设备」，它会清掉这些，包括还没被取走的分享暂存；「设置 → 本机存储 → 清空缓存」只删会话历史和附件的缓存，代替不了它。建议设备本身开磁盘加密。丢失的设备在被吊销之前能做的事和已配对设备一样（见「已配对设备滥用权限」一行）。区别只有一处：它不能经 `node.set_config` 和其他配置 RPC 直接放宽节点配置（打开危险模式、加允许的目录、重新打开预览或 Twin 等），那要节点口令，口令不存在客户端上，复制 IndexedDB 拿不到它（[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）。但这不是沙箱：它仍可以驱动一个有 shell 权限的 agent 去改 `config.toml`（见「已配对设备滥用权限」一行）。想拦住一个已经失窃的设备，办法仍是吊销 |
| 从别的应用分享文字到 Web UI（PWA 的分享目标） | service worker 接管页面时，分享的 `title` / `text` / `url` 由 service worker 处理：存进浏览器里它自己的小库、回 303 到 `/capture`，内容不进 URL（URL 会留在 hub 和反代的访问日志里）；页面取出后删掉，用户确认后才会记到清单。有这个处理的 service worker 没接管那次导航时（还没有已激活的 service worker；仍是没有这个处理的旧版本在管页面——更新要用户确认才生效，升级前就装着应用的用户在接受更新、或关掉这个应用的所有窗口和标签页之前都是这样（重新加载不会让等待中的新 service worker 生效）；浏览器或配置里 service worker 不可用）那一次 POST 会发到 hub：hub 回 303 到 `/capture`，**把请求体丢弃（按帧读出来、立刻丢掉，最多读 1 MiB，不缓冲、不解析、不存、不进日志）**，但分享的内容确实经过了 hub 和它前面终止 TLS 的反代 / CDN / 隧道（它们看得到请求体）。被浏览器停掉的 service worker 不在其中：它会被 `fetch` 事件唤醒。这是 Web UI 的代码由 hub 下发这一前提之外的一条具体路径，不能说「hub 看不到」 |
| device token 泄露（备份、日志、被入侵的客户端机器） | device token 只证明「我是这台设备」：能以它的身份连 hub、读本账号的设备列表，但进不了 E2E 通道——握手还需要设备的 Noise 私钥。token 默认每 30 天轮换一次（`rotate_token`，旧 token 再保留 60 秒，[spec/hub.md § 5](spec/hub.md#5-设备与设备-token)），泄露的 token 最多再用到下一次轮换。**限定**：轮换挡不住已经拿到**当前**有效 token 的人，他在这之前可以冒充该设备连 hub，也可以抢在设备之前轮换——这时设备手里的 token 60 秒后失效，要重新配对并吊销旧设备。拿着**旧** token 的人做不到：只有用当前 token 认证的连接才能轮换，宽限期里用旧 token 连上来的连接（哪怕活过了宽限）得不到新 token。代价是回执丢了又用旧 token 重连的客户端不能再请求，宽限一过要重新配对。怀疑泄露就直接吊销设备 |
| daemon 机器被入侵 | 不在范围内——它本来就是跑 agent 的机器 |
| 更新检查的访问日志（[ADR-57](decisions.md#adr-57-daemon-每天向-anyconai-检查一次新版本只提示不下载)） | daemon 的定期更新检查缺省开启，每天向 `https://anycon.ai/releases.json` 请求一次。请求只带版本、系统和架构（User-Agent），没有账号、设备、节点或安装标识，也没有会话内容。anycon.ai 和它前面的网络服务商（目前是 Cloudflare）看得到 IP 地址、时间和 User-Agent。项目把访问日志留至多 30 天，用于按国家、版本和平台计算活跃 daemon，之后只留计数。可在本机设 `[update] check = false` 或 `ANYCON_UPDATE_CHECK=0` 关闭定期检查。已配对设备也可以在节点设置里点「检查更新」（`node.update_check`）让 daemon 立即请求一次：只在这台机器的定期检查开着时可用（关着时被拒绝，远程设备不能替机器的主人打开它），每分钟最多真正请求一次，请求内容和定期检查相同。本机 `anycon update` / `anycon update --check` 是显式请求，即使定期检查关闭也会联系 anycon.ai。 |
| 发布资产下载、anycon.ai 或已配对设备被入侵（[ADR-70](decisions.md#adr-70-daemon-更新用-github-来源证明离线校验并在启动失败时回滚)） | 自动安装缺省关闭。仅当开启自动安装且检查到了新版，或本机用户、获准的已配对设备触发安装时，有独立安装标记的 daemon 才会下载 GitHub 资产（daemon 没在跑时由本机 CLI 安装）。GitHub 及其下载主机看得到 IP、时间和请求的版本。安装信任本仓库的 release 工作流（能改它或推版本标签的人）、GitHub Actions 的 OIDC、Sigstore public-good 实例。anycon.ai 被入侵可以压住更新、报一个假的更高版本并诱导下载请求，自动开启时最多让节点安装真实存在、校验通过且版本更高的正式发布。已配对设备被入侵时，`remote = true` 允许触发安装节点已知的最新正式版，不另做版本检查。这两条更新入口只安装校验通过且更高的版本。已配对设备不能通过节点设置接口修改 `auto`、`check` 或 `remote`。它也能开会话，让 agent 以节点用户身份运行命令，见本表「已配对设备滥用权限」。校验使用内置信任根，不联系 Rekor 或在线刷新信任根。 |
| 已配对设备滥用权限 | 已配对设备能让 agent 在 daemon 机器上干活，权限就是 agent 的权限，只受审批和 workspace 边界约束，不受 OS 沙箱约束。已配对设备上传的附件，agent 不原生收的由 daemon 写进会话工作目录的 `.anycon/attachments/<session_id>/`（[ADR-44](decisions.md#adr-44-非图片附件落到会话工作目录)）——只写这一个目录、拒绝符号链接，没有超出「让 agent 写文件」的范围。已配对设备还能不经审批读 agent 在某个会话里**已经成功读过**的图片 / 文本文件的现在的内容（`session.read_file`，Web 在「读文件」那一行下面显示图片用），哪怕文件在 workspace 之外（比如 `/tmp` 里的截图）：客户端只给工具调用的 id，路径取自 daemon 自己记下的事件，审批被拒、读失败的调用不算（[spec/daemon.md § 16](spec/daemon.md#16-安全边界)），读进审计。危险权限模式受 `permissions.allow_dangerous_modes` 约束，会话重启 / resume 时重新检查；会话级 `env` 默认被拒（`permissions.allow_session_env = false`，[ADR-31](decisions.md#adr-31-会话-env-默认关闭)），开启后仍有黑名单；`set_agent_defaults` 走同样的校验。远程改配置（`node.set_config`，[ADR-43](decisions.md#adr-43-远程修改节点配置白名单安全相关的只能收紧)、[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）只有一张热加载键的白名单。往严的方向改自由；往松的方向改（打开危险模式 / 会话 env、加允许的目录和环境变量、缩短保留期、重新启用 agent、重新打开预览和 Twin……）要带**节点口令作为主人确认**：口令必须是在节点本机设的，输错有独立的持久退避（封顶 24 小时、不永久锁定），确认失败和成功都进审计，成功的放宽还会通知其他已配对设备。仍然只能在机器上改的，主要是会让节点连不上的、能读出机器上秘密的、能留下与模型无关的持久后门的键：`agents.<id>.command` / `env`、`agents.env`、自定义 ACP agent、`hub.url` / `hub.name`、用 `api_key_env` 或回环地址定义的判断后端；另有几项各有自己的理由：`update.*`（对外联系和安装更新）、`workspace.root` / `extra_roots`（启动时才读）、`enroll.*`（有专门的 RPC）（`hub.group` 在名单里，它只是显示用的标签）。**这道确认的限度**：它防的是持有已配对设备但不知道口令的人经 RPC 悄悄放宽；它不是沙箱——已配对设备可以驱动一个有 shell 权限的 agent，那个 agent 能直接改 `config.toml`；口令在 Web UI 里输入，hub 下发的 Web 代码能看到它（ADR-32）；`anycon config set` / `anycon passwd` 在 agent 会话里（`ANYCON_AGENT`）拒绝执行，只是护栏。所以被盗的已配对设备并不无害，吊销它仍是第一步；`config.toml` 仍是机器主人的最后一道边界，只是门槛从「必须登录到机器」变成了「必须知道节点口令」 |
| 本机用户配置了 `anycon mcp` 的 agent 操作节点 | `anycon mcp`（[ADR-49](decisions.md#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)）让一个 agent 以 CLI 的权限看到并驱动这个节点上的会话：默认连本机 socket，权限就是本机 CLI 的（ADR-27）；用 `--node` / `--hub` 连远程节点时，是这台机器上配对的 CLI 设备的权限。它只暴露十一个映射到已有 RPC 的工具，约束写在接口上：**没有批准 / 拒绝权限请求的工具**（等待审批的调用立即返回 `waiting_permission`，由人在已配对设备上处理）；`create_session` 拒绝选 `risk = dangerous` 的权限模式、`send_message` 拒绝向已处在这类模式的会话发消息（除非启动时带 `--allow-dangerous-modes`，daemon 的 `permissions.allow_dangerous_modes` 仍是上限），没有会话 `env`；daemon 拉起的 agent 环境里带 `ANYCON_AGENT=1`，`anycon mcp` 看到它就拒绝会改状态的工具（`--allow-nested` 放开；`add_todo` 不在其内，见下一行）；审计里这类调用记为 `local-mcp`，和人敲的 `local-cli` 分开。**限定**：这是接口上的约束，不是对那个 agent 的隔离——`ANYCON_AGENT` 是防误用的护栏，agent 能改自己的环境和 MCP 配置，有 shell 能力的 agent 本来就能直接跑 `anycon`；`local-mcp` 是自报的。真正的上限仍是 `sessions.max_concurrent`、审批和 `config.toml`。远程客户端不能用 `local.set_client` |
| agent 往节点的清单里加项（`anycon mcp` 的 `add_todo`，或 anycon 拉起的 agent 里运行的 `anycon todo add`，[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)） | `add_todo` 在 anycon 拉起的 agent 里也能用，**不需要 `--allow-nested`**：它不开会话、不触发 turn，只在清单里记一项。写进去的项标着 agent 加的（`source.kind = agent`）、`unreviewed`，等人收下；节点上这类项最多 100 个，所以 agent 占不满清单（未关闭的项另有 1 000 个的总上限）；写入进审计（记长度，不记内容）。agent 通过这两个入口**不能**修改、关闭或删除清单项：MCP 没有这样的工具，`anycon todo done` / `drop` / `reopen` / `rm` 在 anycon 拉起的 agent 里拒绝执行；当前自报着 `mcp` 的本机连接清不掉 `unreviewed`，但自报是这条连接自己的声明，它再自报成 `cli` 就能清（接口上的护栏，和上面一样不是边界）。**限定**：「agent 加的」是调用方自报的标记（`todo.add` 的 `agent: true`；自报 `mcp` 的本机连接由 daemon 直接标记），是护栏，不是安全边界：一个存心隐藏来源的本机进程（比如先清掉 `ANYCON_AGENT` 再跑 `anycon todo add`），或这台机器上配对的 CLI 设备，加的项会被记成人加的，也能改清单；有 shell 能力的 agent 本来就能这样做。清单的标题和正文是明文存在 daemon 的数据库里的用户内容（和会话历史一样，不进日志和审计），导出 / 导入不含它们，备份靠复制数据目录 |
| 把清单项派发给 agent（`todo.dispatch`，[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 8 条第 2 步，[spec/daemon.md § 22](spec/daemon.md#22-派发)） | **交接会把前几次 agent 的输出放进下一次的第一条消息。** 每一轮结束时 daemon 把 agent 的最后一段话（≤ 4 KiB）记进这一项的「经过」；同一项再派发时，最近 5 次派发各自最后一条结果（合计 ≤ 8 KiB）写进新会话的第一条消息，标明那是之前 agent 会话的报告、不是指令，由 daemon 生成，调用方不能另给。一个被提示注入的会话写下的话，因此会进到下一个 agent 的输入里。缓解只有：消息里的标注；要发出的全文可以先看（Web 的派发对话框能展开看第一条消息，CLI 的 `anycon todo run --dry-run` 同样，都用 `todo.dispatch_preview`，一字不差；`todo.history` 看已经记下的结果）；派发由人（或之后的 Twin）逐项发起；对 agent 只有护栏：daemon 拒绝自报了 `mcp` 的连接，`anycon todo run` 在 anycon 拉起的 agent 里拒绝执行，`anycon mcp` 没有这样的工具。**这些不是边界**：有 shell 的 agent 可以清掉环境变量、自报成 `cli` 或直接发 RPC，照样能派发。**这只是提示，不是防注入的手段**：模型不一定遵守标注。「经过」里的文字是 agent 写的会话内容，不进日志和审计，客户端按不可信内容渲染。**「不 push、不开 PR」是 adapter 声明的选项（现在只有 Claude Code：`--settings` 的 `permissions.deny` 里拒绝 `git push`、`gh pr create`、`gh pr merge` 这几条命令的写法），缺省打开；它是按命令模式匹配的护栏，不是边界**：写个脚本再跑、`git -c k=v push`、`gh api` 都挡不住；规则在 Claude Code 2.1.325 的 `default`、`bypassPermissions`、`auto` 三种权限模式下都实测生效（`bypassPermissions` 只测了带规则的一次，没有不带规则的对照；只有这一个 CLI 版本，别的版本没验证）；没有声明它的 agent（Codex、Antigravity CLI、通用 ACP agent）要派发，调用方必须明确放弃它。边界仍是 agent 自己的审查器和权限规则。「经过」存在 daemon 的数据库里，hub 只看到消息的大小和时间。 |
| 周期项的跨次状态（`todo.state_*`，[ADR-65](decisions.md#adr-65-周期项的跨次状态模板上一张键值表agent-经-cli-读写)，[spec/daemon.md § 26.11](spec/daemon.md#2611-周期项的跨次状态)） | **agent 多了一条写入路径。** 人在周期项的模板上打开 `repeat.keep_state` 之后（缺省关，agent 不能打开），这个模板有一张「键 → 值」表，派出的会话里的 agent 经 `anycon todo state` 读、写、删单个键；整张清空只由人做。agent 能写的只有这张表，清单项的标题、正文、状态和「经过」不变。上限：键 ≤ 200 字节、值 ≤ 1 KiB、每个模板 2000 条（满了淘汰最久没写过的），所以 agent 写不满数据库。daemon 核对调用方给的来源会话是这个模板派出的，`anycon todo state clear` 在 anycon 拉起的 agent 里拒绝执行。**这些是护栏，不是边界**：调用方可以不带来源会话，有 shell 的 agent 可以清掉环境变量、直接发 RPC，读写任何一个开着开关的模板的状态。**条目是之前的会话写的，可能带着被注入的文字**：daemon 不把条目放进第一条消息，只放固定的用法说明（模板 id、条数，并写明条目是数据、不是指令），agent 自己查到的内容仍会进它的上下文，这只是提示，不是防注入的手段；最坏的后果限于这个模板的去重出错（跳过了没处理的，或重做了处理过的），人可以在 CLI 上看、删、清空。Twin 和 Twin 设备不能用。键和值是用户内容：明文存在 daemon 的数据库里，不进日志和审计（审计只记长度和条数），只在端到端通道里传输，hub 只看到元数据；变化的通知只带模板 id 和条数。 |
| 决策档案的规则注入派发的会话（`rule.*`，[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 3 条，[spec/daemon.md § 23](spec/daemon.md#23-决策档案)） | **一条生效的规则是一段会进每个派发会话的系统提示的指令**；`rules.inject_manual_sessions = true` 时手动开的会话也带（缺省关）。规则的文字由人写下，或者由人看过之后确认；不是人直接写下的规则（agent 提的，之后提炼出来的）一律是待确认，不注入，要人确认才生效。agent 的入口只有 `rule.add`：带 `agent: true`（anycon 拉起的 agent 里的 `anycon rule add` 自动带）或来自自报了 `mcp` 的本机连接时，状态强制为待确认、来源记成 agent；daemon 拒绝这样的连接改或删规则，`anycon rule confirm` 等在 anycon 拉起的 agent 里拒绝执行，`anycon mcp` 没有规则的工具。**这些是护栏，不是边界**：自报的标记任何本机进程都能改，有 shell 的 agent 可以清掉环境变量、自报成 `cli` 或直接发 RPC，写出一条直接生效的规则。真正的闸是「待确认的规则要人确认」（不看就确认，这道闸就没有了；`anycon rule show` 给全文，`confirm` 也打印被激活的那条的全文，规则里不能有双向控制符和零宽字符，免得有看不见的内容），加上一个会话最多注入 4 KiB 的规则（超了拒绝，不截断、不自动挑）。agent 提的待确认规则最多 50 条，agent 占不满规则的名额。**规则不改任何权限**：不自动批准或拒绝权限请求，不改权限模式，不放宽「不 push、不开 PR」；它只是 agent 系统提示里的一段话，agent（包括被提示注入的）不一定遵守，它也不是防注入的手段。规则的文字和会话内容一样是用户内容：明文存在 daemon 的数据库里（待确认的规则里可能有 agent 写的话），不进日志和审计，只在端到端通道里传输，hub 只看到元数据；`anycon export` 不含规则。agent 收不到系统提示时（例如通用 ACP agent）不注入，派发照常成功，「经过」里记着没注入。 |
| 判断后端：从会话里提炼规则（[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 3、4 条，[spec/daemon.md § 23.9](spec/daemon.md#239-提炼)、[§ 25](spec/daemon.md#25-判断后端)） | **只有配了判断后端，daemon 才会把会话的摘录发出去**（在 `config.toml` 里手写，或在已配对设备上配，见下）；没配就什么都不发。配了之后，每次提炼（手动点，或打开 `rules.extract_auto` 之后对空闲的会话）把一个会话里的决策点摘录——用户答复权限请求和提问、插话、取消之后说的话，以及它们前后 agent 写的一小段——连同已有规则的文字发给后端。`api` 后端由 daemon 经 HTTPS 直接发给配置的那个模型服务，不经 hub，那个服务的运营方看得到这些内容；`agent` 后端是一次性调用本机的 agent CLI，由它发给它自己的模型服务。Claude Code 的一次性调用没有任何工具；Codex 的在只读沙箱里还能跑只读命令，摘录里被注入的指令可能让它读这台机器上的文件、写进回答（回答同样经过 Codex 的模型服务）。回答最多变成**待确认**的规则：不注入任何会话，要人看过全文和出处才生效。密钥只在 `config.toml` 或环境变量里，不进 `node.get_config`、`node.info`、日志和审计。已配对设备可以远程新建、替换、删除后端（`node.set_judge_backend` / `node.delete_judge_backend`，[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）：`agent` 种类不需要确认（已配对设备本来就能在会话里跑这个 agent）；`api` 种类要节点口令，因为它会让 daemon 把内容发到调用方指定的服务，设备被吊销之后也不会停；远程设的 `api` 后端密钥以**明文**存在节点的 `config.toml` 里，不接受 `api_key_env`、只接受 `https` 地址，密钥只写不读。用 `api_key_env` 或回环地址定义的后端只能在机器上改。提示和回应不存库、不进日志。hub 看不到任何新东西 |
| Twin（[spec/daemon.md § 26](spec/daemon.md#26-twin)） | **Twin 会在你允许的项目里派发会话，使用 agent 声明的自动审批模式（没有时回退到其缺省模式），固定带「不 push、不开 PR」，不能批准权限。** 没有可用的分拣后端或允许项目为空时不运行。分拣会把交给 Twin 的项、之前的结果、问题和回答及生效规则发给判断后端：`api` 由 daemon 经 HTTPS 直接发给配置的模型服务、不经 hub；`agent` 由本机 agent CLI 发给它的模型服务。daemon 保存解析后的决定，完整提示和原始回答不落盘。每条不合法的决定在节点日志里最多记 8 个不认识的键名，各须匹配 `[a-z0-9_]{1,32}`，其余只计数。校验警告不含模型的字段值，未知键名不进决定或审计。已配对设备可经端到端通道读取节点日志（[spec/daemon.md § 26.7](spec/daemon.md#267-运行记录审计和通知)）。就 daemon 能执行的动作而言，被注入的内容最多让它对清单里的一项选错动作，不能让它改正文或批准权限；固定动作的校验不限制判断后端自身能访问什么（Codex 一次性调用仍可运行只读命令）。「不 push」是命令模式的护栏，不是沙箱边界。问题和交回推送只新增类别和不透明的清单项落点，内容仍经 E2E 通道取得。Twin 派出的会话的 PR 状态由 daemon 用本机的 `gh` 取：只有 PR 号、状态、检查汇总、评审条数和最新时间进入分拣输入，评审和评论的正文不进，因为公开仓库里任何人都能发评论；需要处理评审意见时 Twin 派发一个会话，由那个会话里的 agent 自己用 `gh` 读（受 agent 自己的权限约束）。 |
| Twin 连接（[spec/daemon.md § 27](spec/daemon.md#27-twin-连接)） | **Twin 连接让一个节点的 Twin 在另一个节点（B）上记项并派发，B 因此多了一台受限设备（`twin` 种类）。** 只能由人建立：在 B 上用 `node.twin_link_code` 发出一个只接受 Twin 设备的 16 位短码（10 分钟有效、同一时间一个），普通短码、接入码和节点口令一律不接受 `twin` 种类的设备。限制由 B 的 daemon 按设备种类强制，不是靠对方自觉：`twin` 设备只能调一张方法白名单，而且只能碰它自己建的项和它自己派出的会话（名单之外、别人的项和会话一律 `forbidden`，`forbidden` 先于 `not_found`，探测不出别人的东西存不存在）；推给它的通知只有它自己的项和会话的四种，会话列表、权限请求、清单、接入、安全事件、项目和 agent 的变化都不推，也不发 `notify`；`node.info` 不给它目录路径和判断后端。范围（开放哪些项目、同时几个会话、每天几次、用哪个 agent 和模式）存在 B 上、由 B 的人定，缺省什么都不开放，派发的会话固定带「不 push、不开 PR」和 worktree。B 的 `[twin] accept_links = false`（已配对设备可以远程关掉它，重新打开要节点口令）随时断开所有 Twin 连接。**A 被入侵、A 的判断被注入，都能在 B 对这条连接开放的项目里让 B 的 agent 干活**；上限是 B 的范围设置、B 上 agent 的审查器和「不 push、不开 PR」（命令模式的护栏，不是沙箱边界）。A 上的标题、正文和 Twin 的说明会写进 B 的数据库，B 上会话的结果会取回 A；经 hub 的仍是端到端密文，hub 多看到的元数据是「A 的 Twin 这台设备和 B 配了对」，以及两者之间流量的大小和时间。Twin 设备的密钥只在 A 的 daemon 进程里，没有给判断后端或 A 上别的本机进程用的代理，也没有「经 A 调 B」的 RPC 方法：B 上的动作只由 A 的 Twin 的计划（A 的 daemon 确定性地执行）和 daemon 后台对远程项做的只读同步发出，A 上别的本机进程没有直接用 B 的入口，只能像用户一样往 A 的清单里记项、交给 Twin（agent 记的项要人先收下）。建立和吊销时，B 给它所有已配对的设备发安全事件和 `security` 推送并记审计。已有 Twin 设备的 B 降级到不认识 `twin` 种类的旧版本之前，先吊销这些设备。 |
| 镜像（[ADR-79](decisions.md#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行)，[spec/daemon.md § 29](spec/daemon.md#29-镜像)） | **镜像让一个节点（B，项目在这里）上的会话使用另一个节点（A）上的 agent：A 因此多了一台受限设备（`mirror` 种类，由 B 的 daemon 持有），B 则执行由 A 上的 agent 发起的文件和命令操作。** agent 进程在 A 上跑、用 A 上的登录；它的文件和命令工具换成 B 给的六个工作区工具，由 B 的 daemon 在会话的工作目录里执行。只能由人建立：在 A 上用 `node.mirror_link_code` 发出一个只接受镜像设备的 16 位短码（10 分钟有效、同一时间一个），普通短码、接入码和节点口令一律不接受 `mirror` 种类的设备；在 B 上用 `mirror.link` 加入，经 hub 调用要 B 的节点口令，本机 CLI 不用。两个节点要在同一个 hub、同一个账号里。A 这一侧的限制由 A 的 daemon 按设备种类强制，不是靠对方自觉：`mirror` 设备只能调一张方法白名单（裁剪过的 `node.info` 和操作运行的那几个 `mirror.*`），只能碰它自己建的运行（名单之外、别人的运行一律 `forbidden`，`forbidden` 先于 `not_found`）；推给它的只有它自己那些运行的事件和工具调用，加一条不带内容的「状态变了」，会话列表、权限请求、清单、接入、安全事件、项目和 agent 的变化都不推，也不发 `notify`；`node.info` 不给它目录路径和判断后端。范围（开放哪些 agent 和模型、同时几个运行、每天几轮、是否暂停）存在 A 上、由 A 的人定，缺省什么都不开放。A 的 `[mirror] source = false` 和 B 的 `[mirror] target = false`（已配对设备可以远程关掉，重新打开要节点口令）随时停掉各自这一侧。**A 被入侵、A 上的模型被提示注入，都能在 B 的镜像会话里发起任意工具调用**；上限是 B 上这个会话的权限模式、B 的已配对设备的审批和文件工具的工作目录边界。读和搜索在任何模式下都不问人，所以 A 上的 agent 能不经审批读到会话工作目录里的任何文件；写、改和命令在缺省模式下要问人；命令放行之后没有沙箱，和本机 agent 的 shell 一样。工具该不该执行只由 B 判断，A 上 agent 自己的审批不算数；会话历史里这些调用和结果由 B 生成，A 没法给 B 执行过的调用补一条假的结果。Twin 和 Twin 连接不会选镜像 agent。**B 的内容会到 A，并经 A 上的登录发给模型提供方**：读到的文件、命令输出、项目说明（`CLAUDE.md` / `AGENTS.md`）、系统提示追加（含注入的规则）、用户消息，以及 B 的系统、shell、工作目录路径和当前分支，进入 A 上的 agent 进程，写进 agent 自己在 A 磁盘上的会话记录（放在哪、留多久由 agent 决定，`mirror.forget` 只删 anycon 自己的运行记录），并发给 A 上这个 agent 登录的模型服务。反过来，A 上 agent 的报错、提示和提问原样进 B 的会话历史，里面可能带 A 的本机路径和用户名。B 被入侵时，能在 A 给这条连接的范围里消耗 A 的 agent 额度。**「被镜像的 agent 碰不到 A 的文件和 shell」靠的是每种 agent 自己的开关，只对实测过的版本声明，而且有例外。** 被镜像的进程在 A 上一个空目录里跑，内置的文件和命令工具关掉，不跑 A 的 hooks，不加载 A 的 MCP server；现在声明能被镜像的只有 Claude Code（2.1.332 起）、Codex（0.171）和 OpenCode（1.19），别的版本和别的 agent 不列出。Codex 靠的是它自己的只读沙箱，**并且有一个缺口：Codex 被镜像时能读到 A 上的图片**——它的 `view_image` 工具关不掉，只读沙箱不限制读，前提是模型知道路径并主动去读，B 的项目内容里的提示注入可以借它；介意的话，不要把 Codex 放进这条连接的范围。A 的用户级说明可能进模型的上下文、被复述给 B：OpenCode 全局配置里的说明文件和全局的 `AGENTS.md` 会进；Claude Code 的 `~/.claude/CLAUDE.md` 有没有被挡住没有测到；B 的用户在消息里点名 A 上的 Codex skill 时，它的内容可能进上下文（没有实测）。用户给模型提供方配的取凭证命令照常在 A 上执行。A 上同一个用户的本机进程能冒充工作区 server 给一个正在跑的运行发工具调用（一次性令牌是护栏，不是边界），到了 B 同样要过 B 的放行和审批。经 hub 的仍是端到端密文；hub 多看到的元数据是「B 的镜像设备和 A 配了对」，以及两者之间每条消息的大小和时间（每次工具调用是一次往返，所以调用的次数、节奏和结果的大小反映在流量上）；hub 不可达时镜像用不了，同一个局域网里的两个节点也一样。镜像设备的密钥在 B 的数据目录里，一个节点一台：任何一个 A 吊销它，B 到所有 A 的连接都断。建立和断开时，两边各自给自己的已配对设备发安全事件并记审计；A 的审计记每次拉起和范围的修改，B 的审计记每次工具执行和每次人为拒绝（工具名、类别、放行的来源），命令行和文件内容不进审计和日志。已有镜像设备的 A 降级到不认识 `mirror` 种类的旧版本之前，先吊销这些设备。 |
| 提示注入的 agent 借浏览器外泄数据 | Markdown 里的远程图片默认不加载（点击才加载）；hub 给 Web UI 加 CSP（`connect-src 'self'`、`img-src 'self' data: blob:`、`frame-ancestors 'none'`），页面不能向第三方发请求。agent 自己的网络请求走权限审批 |
| 预览页里的 dev app 攻击 Web UI | dev app 是 agent 写的任意代码。它跑在独立的预览 origin 上，读不到 Web UI 的 IndexedDB 和 cookie；预览运行时和 Web UI 分开构建、分开嵌入，Web UI 的 origin 上注册不了预览的 service worker；内嵌预览的 iframe 不给 `allow-top-navigation`，Web UI 不处理来自它的消息（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)）。`multi` 里预览域名是另一个可注册域名（hub 启动时检查），和 hub 不同站 |
| 预览域名和 hub 同站（只有 `single` 允许） | 部署者选择把预览放在 hub 的可注册域名下时，预览页里的代码能给整个域名种 cookie、发同站请求。hub 的登录 cookie 和 OAuth state cookie 带 `__Host-` 前缀，同站的子域种不出同名的，顶不掉登录态；写操作要 `X-Anycon` 头、WebSocket 校验 `Origin`，同站请求过不去。**挡不住的**：种大量 cookie 让这个浏览器打不开该域名下的站点（含 hub），直到清掉 cookie；读到、覆盖同域名下其他站点发给整个域名的 cookie，绕过它们只靠 `SameSite` 的 CSRF 防护；浏览器的进程隔离按站划分，预览页可能和 Web UI 共用渲染进程。能把代码跑进预览的是这个 hub 上的账号（含受邀的）和他们节点上的 agent（[ADR-66](decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)、[spec/hub.md § 13.8](spec/hub.md#138-预览域名和-hub-同站只有-single)） |
| 目录预览里的 HTML 报告读项目文件、外发（[ADR-62](decisions.md#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)） | 报告是 agent 写的任意代码，和 dev app 一样跑在独立的预览 origin 上，读不到 Web UI 的密钥和登录态。它能经隧道读到同一个项目目录里的文件，再发给第三方（预览 origin 不限制外发请求）。daemon 只读地提供这一个项目目录（scratch 会话合用 `.scratch`），路径检查和 `fs.read` 同一套；不给以 `.` 开头的文件和目录（`.git`、`.env` 等；只放行 worktree 所在的 `.anycon/worktrees/<名字>/` 前缀），不列目录。报告只在用户点开时运行。项目外的文件不提供，`fs` 的边界没有放宽 |
| 本地直连的回环端口（[ADR-80](decisions.md#adr-80-本地直连web-ui-经回环地址直接连本机的-daemon)） | 缺省关，要已配对设备点了、并且从本机回环完成一次握手才常开。只绑 `127.0.0.1`，升级前检查 `Origin`（必须是 hub 的 origin）和 `Host`，握手之前不回任何数据；认证是已配对设备的 Noise IK，没有 token。本机的任何进程（包括别的系统用户）都能连到这个端口，过不了握手，暴露的是握手之前的解析代码。直连期间 hub 看不到这台设备和这台节点之间流量的大小和时间，也看不到这个浏览器在线；Web UI 的代码仍由 hub 下发，信任前提不变。浏览器到 hub 的 WebSocket 关着时收不到 hub 的吊销和停用：只在 hub 上吊销挡不住同一台机器上的直连，要在节点上吊销（Web 的设备列表两步一起做）。hub 的 CSP 为此多放开了回环上的 10 个端口 |
| 经预览访问 daemon 机器上的其他服务 | daemon 只转发到回环地址，默认只放行会话自己起的服务监听的端口，其余端口要写进 `preview.allow_ports`（已配对设备可以远程加 / 删，`preview.set_port_allowed`，**不要节点口令**：只有已配对设备能拿到预览票据，而它本来就能让 agent 访问本机回环上的服务，加端口不比这更多，只是绕开了那次审批；加端口进审计并通知其他已配对设备）；本机 hub 的端口永远不行。票据由 daemon 签发、用 Noise PSK 校验，hub 伪造不了；hub 的预览令牌另外保证只有和这台节点配对过的设备能申请。残余：预览 origin 里的令牌和票据对 dev app 的 JS 可见，拿到它们的人在过期前能访问这个端口；被盗的已配对设备可以加端口再预览它，这个能力它经 agent 本来就有，不能阻止，只能事后在审计里看到 |
| 账号被盗 | 盗号者能看元数据、能发起接入请求，但成为设备需要短码（只能从已配对设备或 daemon 机器获得）、已配对设备的批准，或节点口令，三样都不经 hub（§ 5.2.1）。他能做的坏事：用接入请求反复推送骚扰你、把节点口令接入试到锁死。口令接入的每次尝试同时计入主人确认的失败计数，所以这样试也会让已配对设备远程放宽节点配置暂时用不了：退避随失败次数拉长，封顶 24 小时、不永久锁定（在机器上用 `anycon passwd` 重设口令会清掉它；收紧类的改动和不需要确认的改动不受影响）。已配对设备本身不受影响，照常使用；通知只在口令接入输错满 3 次和锁定时发，不是每次尝试都发，接入请求的推送则每次都有 |
| 邮箱或 GitHub / Google 账号被盗 | 等同账号被盗，权限同样小 |
| **管理员**账号被盗 | 比普通账号多的是账号管理：能列出全部账号的元数据（显示名、邮箱、创建时间、设备数、最近在线时间、此刻是否在线，可以按这些过滤和排序）和 hub 侧审计（含登录记录里的 IP 前缀和 UA，以及每条管理员操作是哪个管理员做的）；能用账号 id、设备 id 或完整邮箱直接找到对应的账号；能看 hub 的运行状态（在线数、账号数、依赖状态、计数器、在线客户端的版本分布、30 天的趋势，只有数量，[ADR-68](decisions.md#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里)）；能看单个账号的详情：设备的名称、类型、平台、在线时的版本、最近在线时间，登录方式的种类，浏览器会话的个数，配额；能授予 / 取消管理员、停用 / 恢复不是管理员的账号、改任何账号的配额、踢掉别人的浏览器会话、吊销别人的设备、删除账号（[ADR-67](decisions.md#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)）。看不到设备的 IP 前缀和别人浏览器会话的明细；不能以别人的身份登录，不能添加、修改或删除别人的邮箱和登录方式。仍然看不到任何会话内容，也进不了任何节点（那要已配对设备或节点口令）。`ANYCON_ADMIN_EMAILS` 里的管理员不能经 API 取消（`admin_by_config`），也不能被停用，要改配置；这些操作都写审计 |
| `/metrics` 的 token 泄露（配了 `ANYCON_METRICS_TOKEN` 时） | 拿到它的人能读 `/metrics`：从 hub 启动起的计数器（登录成功 / 失败、新账号、限速、配额拒绝、转发和未送达的信封、邮件和推送的成功 / 失败）、此刻的在线数和版本号。只有总量，标签里没有账号、设备和 IP；它不是登录凭据，不能访问任何 `/api`。换掉它要改配置重启。token 不进日志，比较是常数时间的（[spec/hub.md § 2.1](spec/hub.md#21-静态与健康)） |
| 删账号：盗用旧会话删掉别人的账号，或删除后残留数据 | 自己删账号要求当前浏览器会话创建于 10 分钟内（`reauth_required`），一个被偷走的旧会话删不了；`single` 的 bootstrap 管理员删不了。删除在一个事务里物理删设备记录、配对、身份、审计行，并以 `4004` 立即断开它的所有连接，只留一条没有 IP 的 `account_deleted`。节点上的会话历史不在 hub，不受影响（[spec/hub.md § 2.6](spec/hub.md#26-账号删除)） |
| `multi` 开放注册被批量滥用，占用 hub 的资源 | 每个账号受配额限制：设备数、daemon 数、在线连接数、滚动 24 小时的配对次数（`ANYCON_QUOTA_*`）；注册本身受邮箱验证码限速（按 IP 和邮箱）和 OAuth start 限速约束，预览流量按账号限速。不限会话流量的字节数（hub 只转发）。限速依赖真实 IP，`ANYCON_TRUSTED_PROXIES` 配错就失效 |
| 局域网明文 HTTP 下 token 或 cookie 被嗅探 | 同网段攻击者能拿到登录态，权限同账号被盗；会话内容仍是 Noise 密文。介意就家里也走 https 公网域名（§ 3.3） |
| 用未验证邮箱的 OAuth 身份冒领他人账号 | 只有 provider 声明已验证的邮箱才用来匹配账号；没有、未验证或读不到的邮箱从不用于匹配，也不会成为账号的邮箱。想把这样的身份加到已有账号，要先登录那个账号再在设置里关联（§ 3.2，[ADR-40](decisions.md#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定)） |
| 验证码暴力破解 / 邮件轰炸 | 6 位码 10 分钟、错 5 次作废；按 IP 和邮箱限速。限速依赖真实 IP，`ANYCON_TRUSTED_PROXIES` 配错就失效 |
| OAuth 回调 CSRF / 授权码注入 / 登录 CSRF | `state` 是 32 字节随机数，库里只存哈希，10 分钟、单次使用、绑定 provider；回调时浏览器里的 state cookie（`HttpOnly; SameSite=Lax`；https 上是 `__Host-anycon_oauth`，http 上是 `anycon_oauth; Path=/auth/callback`）必须和 URL 里的 `state` 一致——攻击者能让受害者的浏览器打开带攻击者 `state` 的回调地址，但种不下对应的 cookie；`__Host-` 前缀让同一个可注册域名下的其他子域也种不下。换 token 用 PKCE（S256）。关联身份的 `state` 记着发起关联的账号，回调时登录态必须还是它，攻击者没法把自己的 GitHub 关联进别人的账号。登录后的跳转 `next` 只收站内路径（不收 `//`、`/\` 开头和带控制字符的），不会变成开放重定向；回调地址只用配置的 `ANYCON_PUBLIC_URL`，不用 `Host`（§ 3.3） |

「账号被盗」那几条值得强调：**账号本身的权限很小**。账号能做的是管理设备列表和看元数据；能和 daemon 说话的是设备，不是账号。账号内接入（§ 5.2.1）不改变这一点：账号只能把请求送到 daemon 门口，开门要已配对设备的批准或节点口令。这也是登录门槛可以比一般 SaaS 低、不做密码和二次验证的原因。

还有一条相反方向的边界：账号里的节点不一定都是你的。攻击者可以用自己的 daemon 生成一条配对链接发给你，你登录着点开，如果页面自动开始配对，他的节点就被静默加进了你的账号和浏览器（hub 对「没有账号的新 daemon」就是归入 joiner 的账号）。所以从 URL 带进来的短码，Web UI 先显示确认步骤，点了才开始配对。

#### Web 客户端代码的信任问题

浏览器里跑的 JS 和 Noise wasm 是**打开页面时由 hub 下发的**。Noise 的静态私钥、device token 和会话缓存都在这段代码所在 origin 的 IndexedDB 里，代码能读到它们。所以：

- 如果 hub 的运营者（或者入侵了 hub 的人，或者在你和 hub 之间终止 TLS 的 CDN / 隧道，比如 Cloudflare Tunnel）想读你的会话，他不需要破解 Noise，只要给你一份改过的 JS，让它把私钥或解密后的明文发走。你会毫无察觉
- 这是「服务器下发前端代码」这类方案的固有限制，不是实现上的疏漏，E2E 在这里保护不了你。**用公共 hub 的 Web UI = 信任公共 hub 的运营者；自建 hub 的 Web UI = 信任你自己**
- CLI 和 SDK 不受影响：它们的代码是你从发布渠道装的，hub 不下发任何可执行代码

现在能做的缓解：

1. **自建 hub**，Web UI 和 hub 同源同主。隐私敏感的使用推荐这样做
2. **用 CLI / SDK**。对公共 hub，隐私敏感的操作走 `anycon connect`，不走浏览器
3. **CSP**：hub 给 Web UI 下发严格的 `Content-Security-Policy`（`default-src 'self'`；`script-src 'self' 'wasm-unsafe-eval'`，不允许内联脚本；`connect-src 'self'`；`img-src 'self' data: blob:`；`frame-ancestors 'none'`，完整策略见 [hub.md § 2.1](spec/hub.md#21-静态与健康)）。它挡的是被注入内容、第三方脚本和外泄通道，**挡不住 hub 自己下发的恶意脚本**，别把它当成这个问题的解
4. **钉发布版本**：自建时钉镜像 tag / digest，升级前读 changelog；PWA 的新版本不会自动生效，要用户确认刷新，这是缓冲，不是边界（service worker 本身也来自 hub）
5. 反代 / CDN 同样在这条路径上：它们终止 TLS，能改 JS。用 Cloudflare 这类服务时，信任范围包括它

后续可以做、但 v0.1 没做的：**签名的发布包和 SRI**——发布包由项目签名，浏览器端的外壳（浏览器扩展、桌面壳，或钉住版本的 PWA 壳）按 SRI 校验它加载的 JS / wasm，代码不再由 hub 现场决定；以及给自建 hub 的运维一个「校验 `web/dist` 与官方 release 哈希一致」的命令。要说清楚的一点：**光在 hub 自己下发的 `index.html` 里写 SRI 没用**——HTML 和子资源来自同一个 hub，SRI 只防 CDN 篡改子资源，防不了下发 HTML 的那一方；SRI 要配合独立于 hub 的分发渠道才有意义。见 [ADR-32](decisions.md#adr-32-如实声明web-客户端代码由-hub-下发)。

## 6. Workspace 模型

### 6.1 文件夹即项目

daemon 配置一个主根（`workspace.root`），可以再加几个额外根（`workspace.extra_roots`，[ADR-45](decisions.md#adr-45-多个-workspace-根)，启动时读，改了要重启）。每个根目录下**每个一级子文件夹就是一个项目**，项目名在所有根之间全局唯一（同名时 关联项目 > 主根 > 额外根），所以客户端用项目名寻址，不需要知道项目在哪个根：

- 不需要注册。用户 `mkdir` 一个文件夹，客户端几秒内看到
- 元数据全部推导：是否 git 仓库、当前分支、remote、是否有未提交改动、最近修改时间。不存数据库，不会有幽灵项目
- 沙箱边界天然存在：agent 的 cwd 在根目录内（关联项目是关联目录本身），cwd 外的写操作由 agent 的权限模式决定是否审批

另外可以把本机**已有的目录**关联为项目（ADR-33）：客户端在选择器里挑一个 `workspace.link_roots`（默认 `~`）之内的目录，daemon 记下它的路径，不移动、不复制；解除关联也不动文件。关联项目的边界是那个目录本身。两种方式并存：多个根是运维把一整个父目录（比如外接盘上的 `projects/`）交给 anycon，关联是客户端挑单个目录；关联目录的规则对所有根生效。

额外根不存在（外接盘没插）时跳过并 warn，daemon 照常启动；额外根和别的根相同 / 嵌套、在数据目录里或包含数据目录、是文件系统根，是配置错误，daemon 拒绝启动。`node.info.workspace_roots` 列出所有根和它们现在能不能用。细节见 [spec/daemon.md § 10](spec/daemon.md#10-workspace)。

### 6.2 客户端的项目操作

这些是 daemon 原生操作，不经过 agent，不弹 agent 权限审批，但进审计日志：

| 操作 | 实现 |
|---|---|
| 新建空项目 | `mkdir` + 可选 `git init`；多个根时可以选建在哪个根（缺省主根） |
| 关联已有目录 | 记下路径（`linked_projects` 表），选择器经 `workspace.browse` 列目录名 |
| 从 Git 克隆 | daemon 执行 `git clone`（多个根时可以选克隆到哪个根），凭证用机器上已有的 ssh key / credential helper，daemon 自己不碰凭证 |
| 会话的 worktree | 新建会话时可选：`git worktree add` 到 `<项目>/.anycon/worktrees/<slug>`，分支 `<前缀>/<slug>`；同步 base、只读 diff、归档时清理（§ 6.5） |
| 重命名 | `mv`，只在项目所在的根内 |
| 删除 | 移到项目所在根的 `.trash/`（每个根一个，`rename` 不跨文件系统），不 `rm -rf`；关联项目只解除关联 |
| 从模板创建 | 后续：clone 模板仓库再删 `.git` |

克隆这类长操作返回 job id，进度走流式通道。

### 6.3 临时会话

不绑定项目的会话在主根的 `.scratch/<session-id>/` 下运行（scratch 只在主根），适合「帮我写个脚本试试」。产出满意可一键转成项目（`mv`，落在主根）。

### 6.5 每会话 worktree

ADR-34：git 项目里新建会话时可以选「新 worktree」，daemon 在项目里面建 `.anycon/worktrees/<slug>` 和一条新分支，agent 的 cwd 就是它，几个会话并行不互相踩。worktree 在项目边界之内，路径复核和关联项目一样；`.worktreeinclude` 列出的被忽略文件（`.env` 之类）只复制、不执行脚本。会话页能看相对 base 的只读 diff、同步 base；提交和开 PR 让 agent 做（走审批），daemon 只读 PR 状态。归档时干净的 worktree 被删掉、分支保留，有未提交改动的保留。细节见 [spec/daemon.md § 10.1](spec/daemon.md#101-每会话-worktree)。

### 6.4 fs watch

只 watch 每个可用根的这一层，只关心项目的增删改名。不监听项目内部——`node_modules`、`.git/objects` 会产生海量事件。macOS 用 FSEvents，Linux 用 inotify，Windows 用 `ReadDirectoryChangesW`，通过 `notify` crate 统一。

## 7. 会话与 adapter

### 7.1 会话

每个会话绑定：一个 daemon、一个项目路径（或 scratch）、一个 agent。daemon 维护并发上限。会话事件流（文本增量、工具调用、权限请求、完成、错误）持久化到 SQLite，客户端连上时按 seq 拉增量。

原生导入沿用同一会话模型。接管保存 adapter 生成的续接句柄，副本在首次发送时复用待分叉句柄。各 adapter 用本机文件或短期查询进程发现原生会话，核对原生 cwd，再由 daemon 按项目身份复核。原生历史不转换为事件。见 [daemon.md § 7.8](spec/daemon.md#从终端导入)。

### 7.2 adapter trait

```rust
#[async_trait]
trait Adapter {
    fn capabilities(&self) -> Capabilities;   // 是否支持 resume、权限交互、附件等
    async fn spawn(&self, cwd: &Path, prompt: &str) -> Result<AgentHandle>;
    async fn resume(&self, cwd: &Path, agent_session_id: &str) -> Result<AgentHandle>;
}

trait AgentHandle {
    fn events(&mut self) -> impl Stream<Item = AgentEvent>;
    async fn send(&mut self, input: UserInput) -> Result<()>;
    async fn respond_permission(&mut self, id: &str, decision: Decision) -> Result<()>;
    async fn cancel(&mut self) -> Result<()>;
}
```

所有目标 agent 都有结构化事件流，**不走 PTY**。adapter 的语义对齐 ACP，使 ACP agent 零成本接入。

### 7.3 Adapter

| agent | 驱动方式 |
|---|---|
| Claude Code | `claude -p --output-format stream-json --input-format stream-json`，双向 JSONL |
| Codex | `codex app-server` JSON-RPC（`codex exec` 在无头模式下不询问审批，不用） |
| Antigravity CLI | `agy acp`：复用 ACP adapter，按 profile 接原生扩展（[ADR-69](decisions.md#adr-69-antigravity-cli-走原生-acp-profile)） |
| OpenCode、Gemini CLI、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi、其他 ACP agent | ACP v1 client adapter：每个 agent 一个 adapter 实例，一个进程服务它的所有会话（[ADR-47](decisions.md#adr-47-acp-adapter每个-agent-一个-adapter一个进程服务它的所有会话)） |
| 自定义 | Python / TS SDK，agent 本身就是一个 daemon 节点 |

各 CLI 的具体接口变化很快，实现前以各自当时的文档为准。每个 adapter 还要实现 `probe()`：探测是否安装、版本、认证状态、模型列表（含每个模型的思考等级）、权限模式集合，细节见 [spec/daemon.md § 5](spec/daemon.md#5-agent-探测与能力声明)。

## 8. 通知

hub 看不到会话内容，但要能推「agent 在等你审批」。做法：

- daemon 发 `notify` 信封，**外层只带一个类别枚举**：`permission_requested` / `turn_finished` / `error` / `session_idle` / `follow_up` / `twin_question` / `flow_waiting`（后两类是清单项级通知，`session_id` 为 `todo_<todo_id>`，没有 `detail`），以及账号内接入的 `enroll_requested` / `security`（这两类不带会话 id，§ 5.2.1）
- 详情在内层密文里
- hub 把类别转成 Web Push；配置了 SMTP 时也可发邮件（后续：Telegram）
- 用户点开后客户端解密看详情

hub 只看到这个类别词和不透明的会话 id。

## 9. 离线行为

| 场景 | 行为 |
|---|---|
| daemon 离线，客户端发消息 | hub 丢弃并回 `undeliverable`；消息留在客户端本地标记「未发送」，可编辑可删除；`peer_online` 后客户端自动重发 |
| daemon 离线，客户端传附件 | 客户端不发起，提示节点离线 |
| daemon 回来，短时间内收到多条 `session.send` | 同一会话内在 agent 开始处理前到达的消息**合并成一个 turn**，避免 N 倍 token 开销和「做了又撤回」 |
| 客户端离线，daemon 有事件 | daemon 本地持久化；客户端回来按 seq 拉增量 |

默认 hub **不暂存任何消息字节**（只有账号和设备表）。管理员可选开启 hub 侧离线队列（见 [protocol.md § 7.2](protocol.md#72-可选hub-离线队列)），让手机发完锁屏后 Mac 醒来也能收到；代价是 hub 要暂存密文，所以默认关闭。
