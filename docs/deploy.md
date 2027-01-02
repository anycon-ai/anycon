# 部署

> 镜像 `ghcr.io/anycon-ai/hub` 由 hub 的发布流水线（`.github/workflows/release-hub.yml`）在每个 `hub-v*` 标签上构建，`linux/amd64` 和 `linux/arm64` 两种架构，镜像标签是 `<版本>`（如 `2027.1.0`）和 `latest`（预发布版只有 `<版本>`）。镜像里的 `/usr/share/doc/anycon-hub/` 是许可证和第三方许可证清单。
>
> hub（含 Web UI）的版本号是「年.月.当月第几次」，和节点上 `anycon` 的版本号（如 `0.6.8`）各编各的，不能互相比较（[ADR-95](decisions.md#adr-95-hub-和-web-ui-单独编号单独发布)）；能不能一起用见 § 6。0.6.8 及更早的 hub 和 `anycon` 同号。镜像标签 `0.6` 停在 0.6.8，跟着它的部署要换成 `latest` 或具体版本。
>
> 另有跟着 main 的 `edge` 和 `sha-<7 位提交>` 标签：main 上 CI 全部通过后推送，只有 `linux/amd64`，不是正式版本。用它的话 daemon 也从同一个提交的源码装（`cargo install --path crates/cli --locked`），两边对齐到同一个提交（钉 `sha-…` 比 `edge` 稳）：main 上的协议和迁移随时会变，迁移只前进，换回正式版镜像前要用备份的数据。
>
> 想自己构建（比如改了前端），在仓库根目录构建同名镜像，下面的命令照用：
>
> ```bash
> docker build -f docker/hub.Dockerfile -t ghcr.io/anycon-ai/hub:latest .
> ```

## 1. 边界

**平台 Webhook 需要独立接收服务。** hub 主站只处理登记、授权和撤销，默认关闭公网登记。托管接收服务能读到完整回调及入站验证凭据，积压加密保留最多 48 小时。在线透传要求节点自己持有证书。接收服务使用独立域名、账号与存储，详见[部署步骤](integrations.md#6-自建-hub-的运营者)。不要把平台的回调地址指向 hub 主站或将暂存库混进 hub 备份。

anycon-hub 容器**只做一件事**：在一个明文 HTTP 端口上提供服务。

| 由容器负责 | 由你负责 |
|---|---|
| HTTP + WebSocket 服务 | TLS 证书 |
| 数据库（默认 SQLite，文件在 `/data`；用 Postgres 时库由你提供，§ 3.2） | 反向代理 |
| 数据库迁移 | 域名与 DNS |
| 嵌入的 Web UI | 防火墙 |
| 健康检查端点 | 备份 |

不内置 ACME，不内置 nginx。原因：你已经有自己的反代方案（Caddy、Traefik、nginx、Cloudflare Tunnel），容器里再塞一个只会冲突。

**只跑一个实例。** 路由表、配对 / 接入撮合和限速计数都在进程内存里，不要开多副本，也不要在前面挂负载均衡分流。用 Postgres 存储也一样：它只换存储（多一个可以单独备份、单独扩容的库），不让 hub 变成多实例。

## 2. 最小启动

```bash
docker run -d --name anycon-hub \
  --restart unless-stopped \
  -p 127.0.0.1:8900:8900 \
  -v ./anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com \
  ghcr.io/anycon-ai/hub:latest
```

首次启动，日志里会打印管理员 token：

```
anycon-hub 0.1.0 listening on 0.0.0.0:8900
mode: single
first run — admin token (also saved to /data/admin-token):
  7f3a9c…
open https://hub.your-domain.com and paste it to log in
```

打开 hub 地址，粘贴 token 登录，之后这个浏览器不用再粘。不想用自动生成的 token 可以设 `ANYCON_ADMIN_TOKEN`；token 丢了的时候，改它重启就是恢复出口。注册默认关闭，之后加人用管理员生成的邀请链接。除了 token，配了 SMTP 还能用邮箱验证码登录（先用 token 登录，在「账号设置」里绑定邮箱），配了 OAuth 应用还能用 GitHub、Google 登录（§ 3.1）；passkey 还没实现。

这是 `single` 模式（自建默认）。要让别人自助注册，用 `multi` 模式，见 § 9。

hub 跑在家里、家里走局域网 IP 的部署方式见 § 4「家里跑 hub：局域网 + 公网」。

## 3. 环境变量

下面是**实际生效**的变量。`ANYCON_QUOTA_*`、`ANYCON_ADMIN_EMAILS`、`ANYCON_OAUTH_*` 留空等于没设；设了但值不合法，hub 启动报错（两种模式都校验），在用不到它们的模式里设了合法的值则启动时警告 `ignored`：

| 变量 | 默认 | 说明 |
|---|---|---|
| `ANYCON_PUBLIC_URL` | （必填） | 公网地址，必须是不带路径的 `http(s)://host[:port]`。WebSocket 的 Origin 校验、cookie 属性依赖它。局域网 IP 访问不用写在这里，hub 对私有网段和 localhost 的 http 自动放行。**配对链接不用它**：链接由 daemon 按自己配置里的 `hub.url` 生成（`${hub.url}/pair#code=…`），所以 `anycon init --hub` 填的地址要和用户浏览器访问的一致 |
| `ANYCON_LISTEN` | `0.0.0.0:8900` | 监听地址 |
| `ANYCON_WEBHOOK_SERVICE_TOKEN` | 未设置 | 启用公网入口登记。和独立接收服务共享的 64 位小写十六进制凭据 |
| `ANYCON_WEBHOOK_PASSTHROUGH_SUFFIX` | 未设置 | 透传专用的 DNS 后缀，不含通配符。需先配置服务凭据 |
| `ANYCON_WEBHOOK_PASSTHROUGH_NODES` | 未设置 | 分配给已配对节点的 `完整主机名=设备ID` 列表，以逗号分隔。未分配的主机名不能登记 |
| `ANYCON_MODE` | `single` | `single` 或 `multi`（不区分大小写），其他值启动报错。`multi` 是开放注册 + 配额，没有 bootstrap token、token 登录和邀请，要求至少配一种登录途径（SMTP 或 OAuth），见 § 9 |
| `ANYCON_ADMIN_TOKEN` | （首启自动生成） | 仅 `single`。管理员登录 token。不设则首次启动生成并写入 `/data/admin-token`。改它重启即重置登录。`multi` 里设了会被忽略（启动警告），也不生成、不读写 `admin-token` |
| `ANYCON_ADMIN_EMAILS` | （空） | 仅 `multi`。逗号分隔的邮箱：账号邮箱在这个列表里的就是管理员（读取时判断，不写进库里，所以改了重启即生效，去掉就失去权限）。每一项必须是合法邮箱，不合法启动报错（错误里只说第几项，不回显地址）。`single` 里设了被忽略（警告）。`multi` 里留空会警告：这时只有库里已经被授予管理员的账号能管理 hub，而全新的库里没有这样的账号 |
| `ANYCON_QUOTA_DEVICES` | `10` | 仅 `multi`。每个账号最多多少台（未吊销的）设备，含 daemon。正整数，≥ 1。这四个 `ANYCON_QUOTA_*` 是默认值：管理员可以在 `/admin` 里给单个账号单独设任意几项（§ 9） |
| `ANYCON_QUOTA_DAEMONS` | `2` | 仅 `multi`。每个账号最多多少台 daemon（节点） |
| `ANYCON_QUOTA_CONNECTIONS` | `10` | 仅 `multi`。每个账号最多同时多少条在线连接（正式设备的；临时连接和预览连接不算） |
| `ANYCON_QUOTA_DAILY_PAIRINGS` | `20` | 仅 `multi`。每个账号滚动 24 小时内最多多少次配对和接入，每个成功的撮合记一次（节点发起时记节点的账号，第一次启动、还没有账号的节点由配对它的账号记；输错短码不记）。计数在内存里，hub 重启清零 |
| `ANYCON_OAUTH_GITHUB_CLIENT_ID` / `ANYCON_OAUTH_GITHUB_CLIENT_SECRET` | （空） | GitHub 登录的 OAuth 应用凭据，两种模式都能用。要么两个都设，要么都不设（只设一个启动报错），值不能含空白。配了登录页才出现 GitHub 按钮；回调地址和应用的设置见 § 3.1。client secret 不进日志。`ANYCON_PUBLIC_URL` 不是 https 时启动警告（本机开发可以） |
| `ANYCON_OAUTH_GOOGLE_CLIENT_ID` / `ANYCON_OAUTH_GOOGLE_CLIENT_SECRET` | （空） | 同上，Google 登录 |
| `ANYCON_DATA_DIR` | `/data` | SQLite 文件（用 Postgres 时没有）、管理员 token、Web Push 的 VAPID 密钥（`vapid.json`）等 |
| `ANYCON_DATABASE_URL` | `sqlite://<DATA_DIR>/hub.db` | 存储后端：`sqlite://路径`（默认），或 `postgres://用户:密码@主机:端口/库名`（`postgresql://` 也行），用法见 § 3.2。别的协议启动报错。URL 带密码，hub 不会把它打进日志或错误信息 |
| `ANYCON_TRUSTED_PROXIES` | `172.16.0.0/12` | 逗号分隔的 CIDR / IP：只有直连对端落在这里，hub 才相信 `X-Forwarded-For` / `X-Forwarded-Proto`。默认值是 Docker 默认桥接网段，所以反代也在 Docker 默认网络里时开箱即用；**不在 Docker 里部署时务必显式设置**（填反代的地址），否则要么限速只看到反代的 IP，要么（客户端恰好在这个网段时）客户端能伪造转发头。空串 = 不信任任何代理（`ANYCON_PUBLIC_URL` 是 https 而这里为空时，启动日志会警告：反代后所有人共用反代 IP 的限速桶）。启动时会 info 打出生效的网段。限速靠真实 IP（IPv6 按 /64 归并），这个配错了限速就失效。`ANYCON_PUBLIC_URL` 是 https 时 session cookie 始终带 `Secure`，不依赖转发头 |
| `ANYCON_MAX_ENVELOPE_BYTES` | `262144`（256 KiB），最小 `205824`（一个最坏情况的满片分片信封；更小的值拒绝启动） | 单个信封（外层 WebSocket 帧里的一个 `Envelope`）的大小上限。超过的信封被丢弃，hub 回发送方 `control.dropped { too_large }`（每连接每秒至多一条）；WebSocket 层的硬上限是 `max(2 × 这个值, 64 KiB)`，更大的帧直接断开连接。这是防御性上限，**一条 RPC 消息比它大没关系**：客户端和 daemon 会按 200 KiB 一片分片（[ADR-30](decisions.md#adr-30-内层分片与大小上限)）。调大它没有好处，除非你有特殊的反代 / 内存约束；低于一个满片的分片信封时 hub 拒绝启动 |
| `ANYCON_RATE_CLIENT_BYTES_PER_MIN` | `10485760`（10 MiB），最小 `205824` | 每条客户端连接（web / cli / sdk、临时连接）每分钟的入站字节预算（令牌桶：容量 = 这个值，匀速补充，只有转发成功的信封才扣额度）。超过的信封不丢，hub 退回 `backpressure` 并每秒至多一条 `rate_limited { retry_after_ms }`，发送方暂停后按序重发；只有「一直被限速退回、期间没有任何信封被转发」持续 10 秒才以 `1008` 断开（[spec/hub.md § 3.4](spec/hub.md#34-速率)）。低于最小值拒绝启动 |
| `ANYCON_RATE_DAEMON_BYTES_PER_MIN` | `104857600`（100 MiB），最小 `205824` | 每条 daemon 连接的入站预算。daemon 是它所有客户端的汇聚点：几台设备同时 watch、重连后补历史、大的工具输出都算在这一条连接上，所以比客户端高一个量级。流量大的节点（多设备、长会话）可以再调高；它只是防止一个设备拖垮 hub |
| `ANYCON_LOG` | `info` | tracing 过滤表达式；没设时回落到 `RUST_LOG` |
| `ANYCON_SMTP_URL` | （空 = 不发邮件） | 邮箱验证码登录和邮件通知（[ADR-37](decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)）。`smtps://user:pass@smtp.example.com:465`（隐式 TLS）或 `smtp://user:pass@smtp.example.com:587`（STARTTLS，必须成功）；用户名密码里的特殊字符要百分号编码（`@` → `%40`）。`smtp+plain://host:25` 不加密，只允许本机和内网：`localhost`、`*.localhost`、回环 / 私有（RFC 1918）/ 链路本地 / `100.64.0.0/10`、IPv6 的 `::1` / `fc00::/7` / `fe80::/10`，写主机名也行（docker compose 里可以直接写服务名，`smtp+plain://mailpit:1025`）：hub 每次发信前自己解析它，解析出的地址必须**全部**是本机 / 内网，然后直接连这个 IP（不会被 DNS 搜索域或改解析骗到公网）。IP 字面量不在这些范围、或主机名解析出公网地址：IP 字面量启动就报错，主机名在发信时失败并记 warn（错误信息不带 URL，它含密码）——所以写错成公网主机名时，启动不会报错，要看第一封信的日志。配了它，登录页才出现「邮箱」，账号设置里才能绑定邮箱 |
| `ANYCON_EMAIL_FROM` | （配了 SMTP 就必填） | 发件人，`Anycon <noreply@example.com>` 或裸地址。要是 SMTP 服务商允许的发件地址 |
| `ANYCON_VAPID_SUBJECT` | `ANYCON_PUBLIC_URL`（https 时），否则 `mailto:` + 发件人，再没有就 `mailto:noreply@<PUBLIC_URL 的主机名>` | Web Push 的 VAPID `sub`：推送服务出问题时联系你的方式，`mailto:you@example.com` 或 https 地址。VAPID 密钥本身首次启动自动生成，存 `<DATA_DIR>/vapid.json`，**备份 `/data` 时一起备份**（丢了所有浏览器要重新开启推送） |
| `ANYCON_PREVIEW_URL` | （空 = 关闭预览） | dev server 预览的 origin 模板（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)），如 `https://*.preview-example.net`：`*` 是最左边的一整段，代表每个预览的 label。要一条泛域名解析和一张泛域名证书，见 § 4「dev server 预览」。**`multi` 里预览域名必须和 `ANYCON_PUBLIC_URL` 不在同一个可注册域名下**（`hub.your-domain.com` 配 `*.preview.your-domain.com` 会启动报错）；`single` 允许同站，启动时打一条警告（[ADR-66](decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)）。只有本机开发可以用 http：`http://*.preview.localhost:8900` |
| `ANYCON_PREVIEW_BYTES_PER_MIN` | `536870912`（512 MiB），最小 `205824` | 每个账号预览流量（两个方向合计）每分钟的预算。超了只暂停预览，不影响会话 |
| `ANYCON_PREVIEW_MAX_CONNECTIONS` | `16` | 每个账号同时在线的预览连接数（一个预览域名的所有标签页共用一条） |
| `ANYCON_TERMS_URL` / `ANYCON_PRIVACY_URL` | （空 = 不显示） | 服务条款、隐私政策的地址，两种模式都能用。配了的那个经 `/api/config` 的 `terms_url` / `privacy_url` 下发：登录页最下面显示「继续即表示你同意服务条款，并已阅读隐私政策」并链接过去（只配一个就只提那一个，新标签页打开），`anycon connect` 用邮箱验证码登录前也打印同一句话——这两处是账号被创建的地方（`multi` 的开放注册）。必须是 https：链接显示在登录页上，http 的地址在路上可以被换掉；只有 `localhost`、`*.localhost` 和本机 / 内网 IP 可以用 http（本机开发）。不能带用户名密码。不合法启动报错。开放注册的 hub（§ 9）应该配上；只给自己和邀请的人用的 hub 一般不需要 |
| `ANYCON_METRICS_TOKEN` | （空 = 不开） | 开启 `GET /metrics`（Prometheus 文本格式，[spec/hub.md § 2.1](spec/hub.md#21-静态与健康)），两种模式都能用。至少 16 个字符、不含空白（不合法启动报错，不回显值），用一个长随机串，例如 `openssl rand -hex 32`。抓取时带 `Authorization: Bearer <token>`（Prometheus 的 `authorization: { credentials: … }` 或 `bearer_token`）；没带或不对 `401`，没配时 `/metrics` 是 `404`。内容只有计数器（登录成功 / 失败、新账号、设备认证失败、限速、配额拒绝、转发 / 未送达的信封、邮件和推送的成功 / 失败）、此刻的在线计数和 `anycon_hub_build_info{version,mode}`，没有账号、设备和 IP 的标签。token 不进日志 |
| `ANYCON_SUPPORT_EMAIL` | （空 = 不显示） | 用户写信联系这个 hub 的运营者的地址，两种模式都能用。经 `/api/config` 的 `support_email` 下发：Web UI 的「帮助与反馈」对话框里显示它（账号问题、申请额度、举报滥用写到这里），账号被停用、额度用完时的提示里也指向它。hub 不收也不存任何反馈：邮件由用户自己的邮件客户端发出。必须是合法的邮箱，不合法启动报错（不回显值）。没配时对话框里只有 GitHub Issues 的链接（软件本身的问题），不显示邮箱。公共 hub 配 `contact@anycon.ai` |

**已识别、但还没有实现**的变量：设置了不会报错，hub 启动时在日志里警告「ignored」。这些是后续版本的设计目标：

| 变量 | 计划 | 说明 |
|---|---|---|
| `ANYCON_QUEUE_ENABLED` / `ANYCON_QUEUE_MAX_COUNT` / `ANYCON_QUEUE_MAX_BYTES` / `ANYCON_QUEUE_TTL` | v0.1.x | hub 侧离线队列（默认 `false`、50 条、256 KiB、1 小时）。关闭时 hub 不暂存任何消息，对端离线的消息留在客户端本地待重发 |
| 其余的 `ANYCON_QUOTA_*`（队列配额等） | 随队列 | 上面四个之外的配额变量 |

如果 hub 发现自己被 `http://` 而非 `https://` 访问（通过 `X-Forwarded-Proto` 或 `ANYCON_PUBLIC_URL` 判断），启动日志会给醒目警告，但不拦截——本地开发要用。

### 3.1 登录方式的配置

登录方式由配置决定，和模式基本无关（[ADR-22](decisions.md#adr-22-账号登录方式与身份模型)、[ADR-23](decisions.md#adr-23-token-登录与局域网双-origin)）；token 是例外，只有 `single` 有。没配的方式在登录页不显示。

**token 登录**：`single` 模式专属，不需要任何外部服务，局域网明文 HTTP 下也能用。见 § 2。

**邮箱验证码**：配 `ANYCON_SMTP_URL` + `ANYCON_EMAIL_FROM`（§ 3）。`single` 模式下只给已绑定邮箱的账号用：先用 token 登录，在「账号设置 → 个人资料」里绑定邮箱（会发一封验证码确认邮箱归属），之后任何设备上都能用邮箱 + 验证码登录。不能用邮箱注册，加人仍然走邀请。`multi` 模式下对任何邮箱发码，验证通过时这个邮箱还没有账号就创建一个。

**GitHub / Google**（两种模式都能用，配了凭据才出现）：

- **GitHub**：在 GitHub 的 Settings → Developer settings → OAuth Apps 新建一个 OAuth App，Authorization callback URL 填 `${ANYCON_PUBLIC_URL}/auth/callback/github`，把 Client ID 和生成的 Client secret 填进 `ANYCON_OAUTH_GITHUB_CLIENT_ID` / `_CLIENT_SECRET`。hub 请求的 scope 是 `read:user user:email`，后者用于读取已验证邮箱。读不到邮箱（比如用 GitHub App、没开 Email addresses 权限）也能登录，只是这次登录没有已验证邮箱可用来匹配账号
- **Google**：在 Google Cloud Console 新建 OAuth client（类型 Web application），Authorized redirect URI 填 `${ANYCON_PUBLIC_URL}/auth/callback/google`，Client ID 和 secret 填进 `ANYCON_OAUTH_GOOGLE_CLIENT_ID` / `_CLIENT_SECRET`。hub 只用 `openid email profile` 三个基础 scope，不需要 Google 的应用审核；但 OAuth consent screen 的发布状态要设为 **In production**，否则 Testing 状态有 100 个用户的上限，且用户每 7 天要重新授权
- **回调只回公网地址**：回调 URL 必须是 `${ANYCON_PUBLIC_URL}/auth/callback/<provider>`，所以 `ANYCON_PUBLIC_URL` 要填最终的公网 https 域名（提供方要求 https 回调；用 http 只在本机开发时可以，hub 启动时会警告）。从局域网 IP 或别的域名打开 Web UI 时，登录页的 GitHub / Google 按钮是禁用的；hub 的 OAuth 入口也会把从别的地址来的请求先转到公网地址上
- **反代要把原始 `Host` 传给 hub**（§ 4）：OAuth 入口靠它判断请求是不是来自公网地址
- **账号怎么对应**：先按提供方的稳定用户 ID 匹配已关联的身份；没有，再看提供方**声明已验证**的邮箱是不是某个账号的邮箱，是就关联到那个账号；都不是：`multi` 创建新账号，`single` 要邀请——管理员发的邀请链接打开后，登录页的 GitHub / Google 按钮会带上邀请码，由 hub 在 OAuth 登录时兑换，没有邀请码得到「这个 hub 仅限受邀注册」。没有已验证邮箱的身份不会匹配任何账号：这样的用户先用别的方式登录已有账号，再在「账号设置 → 登录方式」里关联。规则见 [architecture.md § 3.2](architecture.md#32-账号与身份)
- hub 只存 `(提供方, 提供方的用户 ID)` 属于哪个账号，不存用户名、头像和 access token

**Web Push**：无需配置（可选 `ANYCON_VAPID_SUBJECT`）。要求 https 域名（浏览器只在安全上下文里给推送）；iOS 只有加到主屏的 PWA 能收。在「账号设置 → 通知」里对每个浏览器单独开启。

下面是还没实现的方式，写在这里是为了让部署计划有个预期；**hub 现在不认这些配置**（SMTP 服务商：Resend、SES、Postmark、Mailgun 等都提供 SMTP 端点，直接填进 `ANYCON_SMTP_URL` 即可）：

- **passkey**（v0.1.x）：无需配置。WebAuthn 的 RP ID 取自 `ANYCON_PUBLIC_URL` 的域名，所以 hub 一定要在最终域名上跑，中途换域名所有 passkey 作废，用户需要用其他方式登录后重新绑定。要求 https 域名

### 3.2 数据库：SQLite 或 Postgres

默认用 SQLite（`/data/hub.db`），一个文件就是全部数据，自建 hub 够用。公共 hub、想把库放在托管服务里、或者想用 `pg_dump` 做备份和复制时用 Postgres：

```bash
ANYCON_DATABASE_URL=postgres://anycon:密码@db.example.com:5432/anycon
```

- **URL**：`postgres://` 或 `postgresql://`，libpq 风格。用户名、密码里的特殊字符要百分号编码（`@` → `%40`）。参数写在查询串里：`sslmode`（`disable`、`prefer`（默认）、`require`、`verify-ca`、`verify-full`）、`sslrootcert=/path/ca.pem`（自己的 CA；不给时用内置的公共根证书）。库和 hub 不在同一台机器 / 同一个 Docker 网络里时，用 `sslmode=verify-full`（加 `sslrootcert`，服务商用公共 CA 的话不用）：默认的 `prefer` 只是「能加密就加密」，不校验证书，挡不住中间人；`require` 加密但同样不校验。库里是账号、设备、配对等元数据和各种 token 的哈希，没有会话内容（hub.md § 8），但哈希和邮箱也不该在网上明文走。TLS 由 hub 自己用 rustls 做，镜像里不需要装什么
- **准备库**：先建好库和角色（`CREATE ROLE anycon LOGIN PASSWORD '…'; CREATE DATABASE anycon OWNER anycon;`）。hub 启动时自己建表、跑迁移（`crates/hub/migrations/postgres/`），角色要能在库里建表、建索引：做库的属主最省事（Postgres 15 起普通角色不能在 `public` schema 里建表，属主可以），否则要在用到的 schema 上授予 `CREATE`；表放在连接的默认 schema 里（要换 schema：`?options=-c%20search_path%3Dmyschema`，schema 要先建好）。hub 只往自己的表里读写，不需要超级用户
- **版本**：CI 在 Postgres 18 上跑全部 hub 测试；别的版本没有验证
- **连接失败**：连不上、认证失败、迁移失败时 hub 打印原因（主机、端口、库名和驱动的错误，没有密码）并以非零状态退出，不会带着坏掉的存储启动。连接池上限 10，建立连接最多等 10 秒。运行中数据库暂时不可用：请求报错，`/readyz` 回 `503`，库恢复后自动重连，不用重启 hub
- **数据在哪**：账号、设备、配对、邀请、审计、预览 label 等元数据在库里（hub.md § 8）；管理员 token（`admin-token`，`single`）和 VAPID 密钥（`vapid.json`）仍然在 `ANYCON_DATA_DIR` 里，所以 `/data` 卷要保留（容器重建后丢了 `vapid.json`，所有浏览器的推送订阅都失效）
- **SQLite 和 Postgres 之间没有自动迁移**：换后端等于一个新的库，账号、设备和配对不会带过去，设备要重新配对。导出 / 导入工具在计划里
- **只跑一个实例**：Postgres 不改变这一点（§ 1）；限速计数、每日配对名额和在线连接数仍是这个进程内存里的，重启清零
- 完整的 compose 示例（hub + Postgres）：`docker/compose.postgres.yml`

## 4. 反向代理

**反代必须支持 WebSocket 升级**，这是最常踩的坑。

**反代必须把原始 `Host` 传给 hub。** OAuth 登录的入口靠它判断请求是不是来自 `ANYCON_PUBLIC_URL` 的域名，预览域名的路由（下面「dev server 预览」）也靠它。Caddy、Traefik 默认保留；nginx 要写 `proxy_set_header Host $host`（下面的示例有）；Cloudflare Tunnel 不要用 `httpHostHeader` 改写它。反代把 `Host` 改成了内部地址时，OAuth 入口至多把请求转到公网地址一次（跳转地址带 `hop=1`，带着它的请求不再跳），不会死循环，但预览会找不到域名。

### Caddy

```
hub.your-domain.com {
    reverse_proxy 127.0.0.1:8900
}
```

Caddy 自动处理 TLS 和 WebSocket。

### nginx

```nginx
server {
    listen 443 ssl http2;
    server_name hub.your-domain.com;
    # ssl_certificate …

    location / {
        proxy_pass http://127.0.0.1:8900;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 3600s;   # 长连接
    }
}
```

### Traefik（docker labels）

```yaml
labels:
  - traefik.enable=true
  - traefik.http.routers.anycon.rule=Host(`hub.your-domain.com`)
  - traefik.http.routers.anycon.tls.certresolver=letsencrypt
  - traefik.http.services.anycon.loadbalancer.server.port=8900
```

### Cloudflare Tunnel

hub 也可以放在家里，不一定要 VPS：

```yaml
# cloudflared config
ingress:
  - hostname: hub.your-domain.com
    service: http://localhost:8900
  - service: http_status:404
```

Cloudflare 免费版支持 WebSocket。注意 Cloudflare 会终止 TLS 并看到外层信封，但内层仍是 Noise 密文。它也在 Web UI 的信任链上：浏览器拿到的 JS 经过它，一个想读你会话的中间方改一份 JS 就够了（见下面「反代也是信任链的一环」）。

### 家里跑 hub：局域网 + 公网

hub 和 daemon 跑在同一台 Mac mini 上是常见配置：家里用 `http://192.168.1.10:8900` 直连，出门经 Cloudflare Tunnel 或端口转发走 `https://hub.your-domain.com`。

- `ANYCON_PUBLIC_URL` 填公网域名。局域网 IP 不用配置，hub 对私有网段和 localhost 的 http 请求自动放行
- 局域网上用 token（`single`）或邮箱验证码登录。GitHub、Google（以及将来的 passkey）只在公网域名可用
- 同一个浏览器在两个地址上是两台设备，各配对一次，设备列表里会有两条。手机在家连 wifi 时直接用公网域名，就没有这个问题
- 局域网是明文 HTTP：同网段能看到登录态，看不到会话内容，内层是 Noise 密文。介意的话家里也走公网域名

推荐把公网域名作为唯一入口，局域网 IP 留给没有公网域名、断网和首次设置的场景。原理见 [architecture.md § 3.3](architecture.md#33-局域网与公网两个-origin)。

### dev server 预览：预览域名

预览跑在单独的泛域名上（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)、[spec/hub.md § 13](spec/hub.md#13-预览)）：每个预览是 `https://<label>.<预览域名>`，hub 用同一个端口、按 `Host` 区分。没配 `ANYCON_PREVIEW_URL` 的 hub 上没有预览，Web UI 会提示「这个 hub 没有开启预览」。

不管域名怎么选，都要准备两样：

1. **泛域名 DNS**：`*.<预览域名>` 指向 hub（和 hub 主域名同一台机器）
2. **泛域名证书**：`*.<预览域名>`，Let's Encrypt 要用 DNS-01 验证（Caddy 要带对应 DNS 服务商插件的构建，或者用下面的 Cloudflare 方案）

预览域名有三种选法：

| 选法 | 例子（hub 在 `hub.your-domain.com`） | 适用 | 说明 |
|---|---|---|---|
| 另一个域名 | `*.preview-example.net` | 两种模式；`multi` 只能用这种或下一种 | 隔离最完整。公共 hub 用 `aiplace.app` |
| 动态 DNS 的免费子域 | `*.myhub.dedyn.io` | 两种模式 | 不用买域名，隔离和「另一个域名」一样。见下面的教程 |
| hub 域名下的子域 | `*.preview.example.com`、`*.hub.your-domain.com`、`*.example.com` | **只有 `single`** | 不用别的域名，但预览和 hub 同站，有额外的风险。见下面「同一个域名」 |

**为什么 `multi` 不能同站**：预览里跑的是 agent 写的代码。同站的子域能往整个域名写 cookie、发同站请求，而 `multi` 是开放注册，任何人都能让别人的浏览器打开一个跑着自己代码的预览。`multi` 的 hub 配了同站的预览域名会拒绝启动。

#### 不买域名：动态 DNS 的免费子域

[Public Suffix List](https://publicsuffix.org/) 里收了一批动态 DNS 服务的后缀（`dedyn.io`、`duckdns.org` 等）。浏览器和 hub 都把这种后缀下的每个子域当成一个独立的可注册域名：`myhub.dedyn.io` 和你的 `example.com` 不同站，和别人的 `other.dedyn.io` 也不同站。所以它可以当预览域名用，`multi` 也行。

以 [deSEC](https://desec.io)（`dedyn.io`，免费，支持泛域名记录和 DNS-01）加 nginx、[acme.sh](https://github.com/acmesh-official/acme.sh) 为例：

1. 在 desec.io 注册，建一个域名，比如 `myhub.dedyn.io`
2. 给它加一条泛域名记录：子域名填 `*`，类型 `A`，值是 hub 服务器的公网 IP（有 IPv6 再加一条 `AAAA`）
3. 在账号里生成一个 API token，在服务器上签泛域名证书并装到 nginx 读得到的位置（acme.sh 会自动续期，续期后执行 `--reloadcmd`）：

   ```bash
   export DEDYN_TOKEN="<你的 token>"
   acme.sh --issue --dns dns_desec -d 'myhub.dedyn.io' -d '*.myhub.dedyn.io'
   acme.sh --install-cert -d 'myhub.dedyn.io' \
     --fullchain-file /etc/nginx/certs/myhub.dedyn.io.crt \
     --key-file /etc/nginx/certs/myhub.dedyn.io.key \
     --reloadcmd 'systemctl reload nginx'
   ```

4. nginx 加一个 `server_name *.myhub.dedyn.io;` 的 server 块（下面有完整的例子），证书指向上一步的两个文件
5. hub 设 `ANYCON_PREVIEW_URL=https://*.myhub.dedyn.io`，重启
6. 检查：`curl https://<hub 域名>/api/config` 里 `preview_origin_template` 是 `https://{label}.myhub.dedyn.io`；`curl -i https://aaaaaaaaaaaaaaaaaaaaaaaaaa.myhub.dedyn.io/__anycon/config.json` 回 `200`

别的动态 DNS 服务也可以，条件是三条：它的后缀在 Public Suffix List 里（不在的话，同一个后缀下别人的子域和你同站）、支持泛域名解析、能用 DNS-01 签泛域名证书。预览地址依赖这家服务一直可用；它停了，预览打不开，会话不受影响。

#### 同一个域名：只有 `single`

`single` 的 hub 上账号都是你自己建的或邀请的，所以允许把预览放在 hub 的域名下（[ADR-66](decisions.md#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)），三种写法都行：

- `ANYCON_PREVIEW_URL=https://*.example.com`：hub 在 `hub.your-domain.com` 时，一条 `*.example.com` 的解析和一张 `*.example.com` 的证书同时盖住 hub 和预览，最省事。hub 自己的主机名照旧是主站；这个域名下显式建了记录的其他子域不受泛域名解析影响。域名在 Cloudflare 上时，免费证书正好覆盖这一级
- `https://*.preview.example.com` 或 `https://*.hub.your-domain.com`：预览单独占一段，要一张对应的二级泛域名证书

hub 启动时会打一条警告，这是正常的。**决定这么部署之前要知道**：预览仍然是另一个 origin，读不到 Web UI 里的密钥和会话；但它和 hub、和这个域名下的所有站点同站，预览页里的代码（agent 写的代码和它的依赖）因此多出几样能力：

- **给整个域名种 cookie**。hub 自己的登录 cookie 带 `__Host-` 前缀，种不出同名的，登录态顶不掉。但它可以种一大堆 cookie，让这个浏览器打不开 `example.com` 下的站点（包括 hub），直到你清掉这个域名的 cookie；同域名下按名字读 cookie 的其他站点会读到它种的值
- **读到其他站点发给整个域名的 cookie**（设了 `Domain=example.com` 又没有 `HttpOnly` 的）
- **发同站请求**。hub 的写接口要专门的请求头，过不去；同域名下只靠 `SameSite` cookie 防 CSRF 的其他站点挡不住
- **可能和 Web UI 共用一个渲染进程**：浏览器的进程隔离按站划分，对 Spectre 一类旁路攻击的隔离比跨站弱

谁能把代码跑进预览：这个 hub 上每个账号的节点上的 agent，以及每个账号本人（他可以把指向自己节点的预览链接发给别人打开），受邀的账号也算。

所以同站适合「这个域名下只有 hub，或者只有不怕上面这几条的东西，账号都是自己人」。域名下还有邮箱后台、支付、别的登录站点时，用另一个域名或上面的动态 DNS 子域。

#### 反代和 Cloudflare

DNS 和证书备好之后，设 `ANYCON_PREVIEW_URL=https://*.<预览域名>`，重启 hub。反代要把原始 `Host` 传过去、支持 WebSocket，和主域名一样。nginx：

```nginx
server {
    listen 443 ssl http2;
    server_name *.preview-example.net;
    # ssl_certificate：*.preview-example.net 的泛域名证书

    location / {
        proxy_pass http://127.0.0.1:8900;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 3600s;
    }
}
```

**用 Cloudflare 代理时**：

- 域名托管在 Cloudflare，加一条**橙云（代理）**的泛域名记录 `*` → hub 服务器。免费的 Universal SSL 覆盖一级泛域名 `*.<预览域名>`，所以 label 直接放在一级（`<label>.preview-example.net`，不要 `<label>.preview.preview-example.net`——二级泛域名要付费的证书）
- 源站证书用 Cloudflare Origin CA 签一张 `*.<预览域名>` 的，SSL 模式 Full (strict)
- WebSocket 默认就开着。**关掉会往页面里注入脚本或改写内容的功能**（Rocket Loader、Email Obfuscation、自动压缩 HTML 一类）：它们会被 CSP 拦掉，还会破坏 service worker 的引导
- 缓存保持「遵循源站头」（Respect Existing Headers）：hub 给 `sw.js`、引导页发的是 `no-cache` / `no-store`
- Cloudflare 终止 TLS，看得到外层信封和预览运行时的代码，看不到隧道里的内容；它在预览运行时的信任链上，和 Web UI 一样（下面「反代也是信任链的一环」）
- 用 Cloudflare Tunnel 时，ingress 里加一条 `hostname: "*.<预览域名>"`，DNS 加一条泛域名 CNAME 指向隧道

**公共 hub 的做法**：`hub.anycon.ai` 和 `*.aiplace.app` 都不经 Cloudflare 代理，两条记录是 DNS only（灰云），访问者直连 hub 所在的机器，TLS 终止在这台机器的 nginx 上。Cloudflare 对这两个域名只做 DNS。证书是 Let's Encrypt 的：`hub.anycon.ai` 用 HTTP-01，泛域名 `*.aiplace.app` 用 DNS-01。label 同样放在一级。

预览的流量全部经过 hub 所在的机器，`ANYCON_PREVIEW_BYTES_PER_MIN` 按机器带宽设。

### hub 下发的响应头和 `index.html`

hub 对 HTML 响应（Web UI 和 SPA 回退）下发 CSP，`script-src 'self' 'wasm-unsafe-eval'`，**没有 `unsafe-inline`**：`index.html` 里不能有内联 `<script>`（主题脚本是外置的 `/theme.js`），也不能用 `blob:` Worker / `eval`。所以 hub 前面的反代**不要**改写 `index.html` 注入脚本（比如统计代码、Cloudflare 的自动注入类功能要关掉），会被浏览器拦掉。自己改前端并重新构建时同理。

### 反代也是信任链的一环

Web UI 的代码由 hub 下发，经你的反代 / 隧道 / CDN 到浏览器。E2E 保护的是会话内容不被 hub 和中间方在转发时看到，但**不保护你不被「下发给你的 JS」出卖**：任何能改这份 JS 的人（hub 运营者、被入侵的 hub、终止 TLS 的 CDN 或隧道）都能让页面把 Noise 私钥和明文发走（[architecture.md § 5.6](architecture.md#56-威胁模型)、[ADR-32](decisions.md#adr-32-如实声明web-客户端代码由-hub-下发)）。部署上的含义：

- 隐私敏感的使用**自建 hub**，并让 TLS 终止在你自己控制的反代上；用公共 hub 时，敏感操作走 CLI / SDK，不走浏览器
- **不要覆盖或去掉 hub 发的安全头**，尤其是 `Content-Security-Policy`（`default-src 'self'`、`connect-src 'self'`、`img-src 'self' data: blob:`、`frame-ancestors 'none'`，完整策略见 [spec/hub.md § 2.1](spec/hub.md#21-静态与健康)）。反代自己再加头可以，但不要和它冲突
- 钉住镜像的完整版本号（如 `ghcr.io/anycon-ai/hub:2027.1.0`）或 digest，升级前读 [hub 的更新记录](../CHANGELOG-hub.md)，别让 `latest` 标签在你不知道的时候换了前端代码

### docker compose 示例（含 Caddy）

```yaml
services:
  hub:
    image: ghcr.io/anycon-ai/hub:latest
    restart: unless-stopped
    environment:
      ANYCON_PUBLIC_URL: https://hub.your-domain.com
    volumes:
      - ./anycon-data:/data

  caddy:
    image: caddy:2
    restart: unless-stopped
    ports: ["80:80", "443:443"]
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile
      - caddy-data:/data

volumes:
  caddy-data:
```

完整示例在 `docker/` 目录：`docker/compose.yml`（SQLite）、`docker/compose.postgres.yml`（hub + Postgres）。

## 5. 备份

用 Postgres 时：库用 `pg_dump` 备份，`/data` 卷里的 `vapid.json`（以及 `single` 模式的 `admin-token`，除非你用 `ANYCON_ADMIN_TOKEN` 固定了它）另外备份：

```bash
# docker/compose.postgres.yml 的容器名；自带的 Postgres 换成你的主机和用户
docker exec anycon-postgres pg_dump -U anycon -Fc anycon > anycon-$(date +%F).dump
docker run --rm -v anycon-data:/data -v "$PWD":/backup alpine tar czf /backup/anycon-data-$(date +%F).tgz -C /data vapid.json admin-token
# 恢复：先停 hub，再导入到一个空库
docker exec -i anycon-postgres pg_restore -U anycon -d anycon --clean --if-exists < anycon-2026-01-01.dump
```

`pg_dump` 是一致的在线快照，不用停 hub。两份备份来自同一时刻不是必须的：`vapid.json` 只在首次启动时生成，之后不变。托管的 Postgres 用服务商自带的备份 / 时间点恢复即可。

SQLite 模式下，`/data` 目录就是全部状态：

```bash
docker exec anycon-hub anycon-hub backup /data/backup.db   # 在线一致性备份（v0.1.x，v0.1 的镜像还没有 backup 子命令）
```

v0.1：直接停容器复制 `/data` 目录（或在宿主机上对 `hub.db` 跑 `sqlite3 hub.db ".backup backup.db"`）。

**升级之前先备份**（§ 6）：hub 的数据（SQLite 的 `hub.db` 或 `backup` 出来的文件，Postgres 的库）和每个节点的 daemon 数据目录都要有一份升级之前的。数据库迁移只前进，降级靠的就是这份备份。

**提醒**：hub 里没有会话历史。历史在每台 daemon 的数据目录（默认 `~/.anycon/`），那边要单独备份：停掉 daemon 复制整个目录，或者在线 `sqlite3 ~/.anycon/daemon.db ".backup backup.db"`（附件在 `~/.anycon/blobs/`，一并复制）；只想带走会话历史（含附件，已归档的会话也在）用 `anycon export`，换机器后 `anycon import` 导入（zip 里是明文内容，不含密钥和配对设备，按数据目录同等保管；格式见 [spec/daemon.md § 20](spec/daemon.md#20-导出文件格式anycon-export--import)）。

## 6. 升级

```bash
docker pull ghcr.io/anycon-ai/hub:latest
docker stop anycon-hub && docker rm anycon-hub
docker run -d --name anycon-hub …                 # 和 § 2 同样的参数，数据卷不变
```

`docker restart` 不会换镜像，要删掉容器再用新镜像建一个（数据都在 `/data` 卷里）。compose 下是 `docker compose pull && docker compose up -d`。钉了版本的话，先把标签改成新版本。hub 启动时自动跑迁移。兼容策略：

- 每版 hub 的发布说明写明它支持的最低节点版本。更早的节点要先升级，否则用不了这一版的 Web UI
- 节点可以比 hub 新。节点的某个功能要更新的 hub 才能用时，写在 `anycon` 的更新记录里
- 0.x 阶段不保证，升级前看 [hub 的更新记录](../CHANGELOG-hub.md)和 [`anycon` 的更新记录](../CHANGELOG.md)；拿不准时两边都升到最新，先升 hub

**升级之前先备份**（§ 5）：hub 的数据（SQLite 的文件，或者 Postgres 的库）和每个节点的 daemon 数据目录。数据库迁移只前进：新版本启动时把库迁到新结构，旧版本在迁移过的数据上**拒绝启动**，不会悄悄跑坏。所以降级只能把升级之前的备份恢复回去，升级之后新加的内容（会话、设备、配置的改动）会丢。旧版本看到新数据时的报错是这样的，搜得到：

- hub（0.4 之前的版本）：`anycon-hub: failed to start: migration error: migration <n> was previously applied but is missing in the resolved migrations`
- daemon（0.4 之前的版本）：`error: error: store: migration: migration <n> was previously applied but is missing in the resolved migrations`

0.4 起的版本遇到同样的情况会直接说「数据是更新版本的 anycon 写的（数据库迁移 n 这个版本不认识）；用更新的版本，或者恢复升级之前的备份」（hub 说的是 SQLite 文件或 Postgres 库，daemon 说的是数据目录的路径）。hub 和节点一起升级时先升级 hub：0.4 的 Twin 连接和 Twin 提问的推送要求 hub 也是 0.4，0.3.x 的 hub 拒绝 Twin 设备、也不推送 Twin 提问；支持流程运行的 daemon 会发 `flow_waiting`（流程在等你处理）：先升级到识别此类别的 hub，再升级节点。旧 hub 推不出这个类别，在线的客户端仍能收到运行变化；其余功能照常（兼容策略见上面）。

**重启前看一眼有多少人在用。** 管理员在 `/admin` 的概览和「系统」页（`GET /api/admin/status`，[spec/hub.md § 2.4](spec/hub.md#24-管理-apiadmin)）里能看到此刻的数字：在线设备、在线账号、开着客户端的账号（有浏览器、CLI 或 SDK 设备在线）、在线节点和客户端、最近一分钟有流量的连接、进行中的配对和接入、预览连接。只有数量，不含账号、设备和 IP；数字来自 hub 内存，重启后从零开始。重启会打断的东西（[spec/hub.md § 3.1](spec/hub.md#31-连接生命周期)）：

- `docker stop`（SIGTERM）触发优雅关停：hub 不再接受新连接，给每条连接发 `4002 restarting`，最多等 5 秒再退出。daemon、Web UI 和 SDK 收到 `4002` 后在 1–3 秒的随机延迟后重连；新 hub 起来之前连不上的，按各自的退避继续重试
- 进行中的配对和接入只在 hub 内存里，会失败，要重新发起
- 预览连接一起断开，预览页按自己的退避（从 0.5 秒起）重连，断开时正在加载的请求失败
- 转发中的信封随连接断掉，hub 不暂存它们；重连后两端重新握手，还没完成的请求和传输由客户端重试或报错

## 7. 健康检查与监控

- `GET /healthz` → `200`，JSON `{ "status": "ok", "version": … }`，不查库
- `GET /readyz` → 数据库可用时 `200`，否则 `503`（SQLite 和 Postgres 都是）
- 镜像自带的 `HEALTHCHECK`（`anycon-hub healthcheck`）只探本机的 `/healthz`，不读 `ANYCON_DATABASE_URL`、不连库：用 Postgres 时它照样能用，Postgres 暂时不可用也不会让容器被判 unhealthy 而被重启（反代和编排要「数据库可用才接流量」的话用 `/readyz`）
- `GET /metrics`：配了 `ANYCON_METRICS_TOKEN`（§ 3）才有，Prometheus 文本格式，带 `Authorization: Bearer <token>` 抓取。有计数器（从 hub 启动算起，重启清零）、此刻的在线计数和版本，没有直方图和队列深度
- 不跑 Prometheus 也能看：`/admin` 的「系统」页有依赖状态（数据库现查；SMTP、推送、GitHub、Google 是 hub 最近一次真的用到它们时成功还是失败）、同一组计数器、在线客户端的版本分布，以及 24 小时 / 7 天 / 30 天的趋势。趋势来自 hub 每 5 分钟写进库里 `hub_samples` 表的一行（在线计数、账号数和设备数、各计数器的增量，没有账号、设备和 IP），保留 30 天。此刻的在线人数看 `/admin` 的概览（§ 6）

### 7.1 探测什么

| 探测 | 期望 | 说明 |
|---|---|---|
| `GET https://<hub>/healthz` | `200` | 进程活着、反代和证书正常。响应里的 `version` 可以用关键字检查，升级后确认换上了新版本 |
| `GET https://<hub>/readyz` | `200` | 数据库可用。只有它挂、`/healthz` 正常，就是库的问题 |
| `GET https://aaaaaaaaaaaaaaaaaaaaaaaaaa.<预览域名>/__anycon/config.json` | `200`，JSON | 开了预览才需要。26 个 `a` 是一个格式合法的 label，不需要真的存在：这一条验证泛域名 DNS、泛域名证书和按 `Host` 的路由（[spec/hub.md § 13.2](spec/hub.md#132-预览域名上的-http)） |
| 证书到期 | 剩余 > 14 天 | 证书由 Cloudflare 或托管平台管理时可以省掉 |

**探测要放在 hub 那台机器之外**：机器宕机、断网时，跑在它上面的监控也一起停了，没人报警。外部探测的免费档（UptimeRobot、Better Stack 一类）就够用，顺便能给用户一个状态页；也可以在另一台机器上跑 Uptime Kuma。

### 7.2 小机器怎么监控

2 核 2 GB 这一档跑 hub + Postgres + 反代绰绰有余，但放不下一套 Prometheus + Grafana（光 Prometheus 就要几百 MB 内存）。hub 自己的趋势在 `/admin` 的「系统」页（§ 7，存在 hub 自己的库里，不需要 Prometheus）；`/metrics` 留给已经有 Prometheus 的人。其余按下面分层：

- **可用性**：§ 7.1 的外部探测，告警发邮件或 IM
- **主机资源**：先用云厂商自带的主机监控（CPU、内存、磁盘、公网出入带宽，大多免费、带告警，不占机器资源）。建议的告警：内存 > 85% 持续 5 分钟、磁盘 > 80%、公网出带宽 > 上限的 80% 持续 5 分钟。要看到每个容器的用量，再装一个轻量的 agent（例如 Beszel 的 agent，常驻内存几十 MB 以内），面板放在别的机器上
- **日志**：hub 的日志不含会话内容（[spec/hub.md § 10](spec/hub.md#10-日志纪律)），值得留意的是 `WARN` / `ERROR`：数据库错误、邮件和推送发送失败、限速和配额拒绝突然增多。`docker compose logs --since 1h hub | grep -E 'WARN|ERROR'` 先手动看；不必为这一台机器上集中日志
- **日志轮转**：Docker 默认的 `json-file` 不轮转，日志会慢慢写满磁盘。在 compose 里给每个服务加上：

  ```yaml
      logging:
        driver: json-file
        options: { max-size: "10m", max-file: "5" }
  ```

  这是按大小轮转，流量小的时候一份日志可能留得比你想的久。要按天数保留（比如隐私政策里写了日志保留期），改用 `driver: journald`，并在宿主机的 `/etc/systemd/journald.conf` 里设 `MaxRetentionSec=30day`、`SystemMaxUse=500M`
- **内存**：加 1–2 GB swap，防止突发时被 OOM killer 杀掉进程。Postgres 在这一档设 `shared_buffers=128MB`、`max_connections=20` 就够了（hub 的连接池上限是 10，§ 3.2）
- **备份**：`pg_dump` 的定时任务（§ 5）是否成功也要能看到。最简单的办法是任务成功后 ping 一个心跳地址（Healthchecks.io 一类），心跳到期没来就告警

### 7.3 带宽：怎么测、怎么设限

hub 转发所有会话流量（密文）。一个字节从发送方进来、再发给接收方，所以**服务器出方向的流量 ≈ 转发的全部字节 + Web UI 静态文件 + 预览流量**。云服务器的出带宽通常是最先碰到的上限（入方向一般不限速或限得宽得多）。换算：1 Mbps ≈ 每分钟 7.2 MiB，3 Mbps ≈ 每分钟 21 MiB，而且是所有用户共用。

几个默认值都比小带宽机器的整条出口大：每条 daemon 连接每分钟 100 MiB（`ANYCON_RATE_DAEMON_BYTES_PER_MIN`），每个账号的预览每分钟 512 MiB（`ANYCON_PREVIEW_BYTES_PER_MIN`，约 72 Mbps）。它们防止一台设备拖垮 hub，不负责在用户之间分带宽。

**怎么测**：

- 宿主机装 `vnstat`（常驻开销很小）：`vnstat -5` 看 5 分钟粒度、`vnstat -d` 看每天的总量，测试时 `vnstat -l` 看实时速率
- 分容器看：`docker stats --no-stream` 的 `NET I/O` 是容器启动以来的累计，测试前后各读一次相减
- 估预览需要多少带宽：在一个新的隐私窗口里打开一个典型项目（比如一个 Vite 应用）的预览，记下这次加载的出方向字节数和耗时；再刷新一次（service worker 的条件请求缓存生效后），再改一行代码看一次热更新。冷加载的字节数 × 8 ÷ 你能接受的秒数，就是一个人打开预览需要的带宽；再看同时有几个人在用

**怎么减**：

- hub 自己不压缩 HTTP 响应。Web UI 第一次打开要传将近 1 MB 的 JS 和 wasm（主程序、加密模块、会话页），在反代上打开压缩（Caddy 的 `encode zstd gzip`、nginx 的 `gzip on` 加上 `gzip_types application/javascript application/wasm text/css`），或交给 Cloudflare
- 带哈希的静态文件（`/assets/*`）hub 发的是 `Cache-Control: public, max-age=31536000, immutable`，Cloudflare 一类的 CDN 可以把它们缓存在边缘，Web UI 的加载流量基本不再经过你的出口（`.wasm` 可能要单独加一条缓存规则）。Cloudflare 因此在 Web UI 的信任链上，见 § 4「反代也是信任链的一环」
- 按测出来的数调低 `ANYCON_PREVIEW_BYTES_PER_MIN`，让一个账号的预览只占出口的一部分（比如 3 Mbps 的机器设成每分钟 10 MiB 左右，`10485760`）。超出预算只暂停预览，不影响会话
- 出带宽固定、流量是一阵一阵的，按流量计费（峰值带宽设高、配一个费用告警）往往比买固定带宽合适

## 8. daemon 侧

安装 `anycon`（daemon 和 CLI 是同一个二进制）。macOS / Linux 首选安装脚本，只有它装的能自更新（[spec/daemon.md § 24](spec/daemon.md#24-更新检查)，ADR-70）：

```bash
curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh | sh
```

另外两种方式不能自更新，各用自己的工具升级：

```bash
brew install anycon-ai/tap/anycon        # macOS / Linux 的 Homebrew，用 brew upgrade 升级
cargo install --path crates/cli --locked # 从源码，在仓库根目录
```

Windows 上在 PowerShell 里：

```powershell
irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 | iex
# 从源码：两个都装（第二个是服务用的、没有控制台窗口的启动器 anyconw.exe）
cargo install --path crates/cli --locked; cargo install --path crates/windows-launcher --locked
```

预构建的二进制覆盖 macOS arm64 / x64、Linux x64 / arm64（glibc 2.35 及以上，Ubuntu 22.04、Debian 12 及更新）和 Windows x64（Windows 10 1809 / Server 2019 及以上；Windows on Arm 用 x64 版）；其它平台（musl、更老的 glibc）从源码构建。安装脚本校验 sha256、装到 `~/.local/bin`，不用 sudo；环境变量加在 `sh` 前面：`… | ANYCON_VERSION=0.1.0 sh` 装指定版本，`ANYCON_INSTALL_DIR` 改安装目录。Windows 的 `install.ps1` 同样校验 sha256，装到 `%LOCALAPPDATA%\Programs\anycon\bin` 并加进用户 PATH，不需要管理员权限，同名的环境变量先在 PowerShell 里设好（`$env:ANYCON_VERSION = '0.1.0'`）。每个 [GitHub Release](https://github.com/anycon-ai/anycon/releases) 附带各平台的压缩包、`SHA256SUMS` 和构建来源证明（`gh attestation verify <文件> --repo anycon-ai/anycon`），压缩包里有 `THIRD-PARTY-LICENSES.txt`。

```bash
anycon init
```

`anycon init` 在终端里逐项问：hub（缺省是公共 hub `https://hub.anycon.ai`；自建 hub 填它的 `ANYCON_PUBLIC_URL`）、workspace 目录、节点名，写好配置后问要不要装成服务并启动（launchd (macOS) / systemd user (Linux) / 计划任务 (Windows)），等 daemon 连上 hub，再问要不要立即配对浏览器（[spec/cli.md § 3.1](spec/cli.md#31-安装与运行)）。脚本里不提问：`anycon init --hub https://hub.anycon.ai --workspace ~/anycon --yes`，再 `anycon service install`、`anycon pair`。之后：

```bash
anycon passwd                              # 一次：设节点口令。它也用来确认已配对设备放宽节点设置（见下）
anycon doctor                            # 检查网络、agent CLI 是否安装、权限
```

**节点口令**：在 daemon 机器上运行一次 `anycon passwd`。已配对设备（Web 节点设置、SDK）收紧设置不需要确认，放宽（重新打开关掉的安全开关、增加允许的目录或环境变量、新建 `api` 判断后端等）要带这个口令；只有在本机设的口令才算，从已配对设备上设的不算。从旧版本升级的节点，已有的口令也要在本机重设一次才有这个用途（[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)，[spec/daemon.md § 3](spec/daemon.md#3-配置-configtoml)）。

**升级**：安装脚本装的节点用 `anycon update`（或 Web 节点设置里的「立即更新」；`anycon config set update.auto true` 打开自动安装，缺省关）。它校验 GitHub 构建来源证明，等空闲才重启（`--now` 不等），迁移前给数据库做快照，新版启动失败就还原二进制和快照，不需要手动 `anycon service restart`。已有的、没有安装标记的独立二进制，在本机运行一次 `anycon update` 并确认就纳入自更新。从 Homebrew 换到安装脚本：`brew uninstall anycon`，运行安装脚本，再 `anycon service install` 让服务指向新路径。

其他安装方式（Homebrew、源码、Windows）手动升级（`brew upgrade anycon`、重新构建或重跑 `install.ps1`），升级前先备份数据目录（§ 5）：daemon 数据库的迁移同样只前进，旧版本在新数据上拒绝启动，降级要恢复升级之前的备份（报错文字见 § 6）；hub 和节点一起升级时先升 hub。升级后 `anycon service restart` 换上新版本。服务文件记的路径升级后不变：Homebrew 装的记 formula 的固定入口 `<prefix>/opt/anycon/bin/anycon`，不记带版本号的 Cellar 路径。

Windows 上的服务是当前用户的计划任务 `anycon`：登录时启动、失败后每分钟重试、不限运行时长、用电池时照常运行，不需要管理员权限。任务运行同目录的 `anyconw.exe`，它不带控制台窗口地拉起 `anycon.exe daemon`；没有 `anyconw.exe` 时直接运行 `anycon.exe`，会有一个控制台窗口（关掉它 daemon 就停了）。daemon 在跑的时候 `anycon.exe` 被占用、不能覆盖，安装脚本先把旧文件改名再放新的，之后照样 `anycon service restart`（[ADR-42](decisions.md#adr-42-windows命名管道job-object计划任务)）。

daemon 数据目录 `~/.anycon/`：

```
~/.anycon/                      ANYCON_HOME 可改
├── config.toml                 daemon 配置
├── daemon.db                   会话历史、FTS、审计（SQLite）
├── keys/
│   ├── node.key                Noise 静态私钥，0600
│   ├── device-token            hub 签发的设备 token，0600
│   └── device-token-issued-at  这个 token 的签发时间（Unix 毫秒，轮换用），0600
├── peers.json                  已配对设备公钥（数据库的镜像）
├── daemon.sock                 本机 CLI 通道，0600（Windows 上是命名管道 \\.\pipe\anycon-<hash>，不在这个目录里）
├── logs/                       daemon 日志，默认保留 7 天
├── client/<hub-host>/          CLI 作为客户端设备时的密钥和 token
├── update-install.json         安装进度和上次回滚
├── update-check.json           更新检查上次的时间和结果
└── blobs/                      图片附件（ADR-35）
```

完整说明见 [spec/cli.md § 2](spec/cli.md#2-目录与配置)。Windows 上 `~` 是 `%USERPROFILE%`；这个目录没有权限位，daemon 给它设一份只有当前用户、SYSTEM 和 Administrators 能访问的 DACL，里面的文件继承它。

Mac 睡眠后 daemon 会自动重连，但如果 Mac mini 要 7×24 可用，系统设置里要关掉「允许电脑自动进入睡眠」。

**更新检查**（[ADR-57](decisions.md#adr-57-daemon-每天向-anyconai-检查一次新版本只提示不下载)，[spec/daemon.md § 24](spec/daemon.md#24-更新检查)）：缺省开着时，daemon 起来几分钟后、之后大约每 24 小时一次向 `https://anycon.ai/releases.json` 发一个请求，有更新的正式版本就在 `anycon doctor`、Web UI 节点设置的「关于」和 daemon 日志里提示。这里只说 `anycon`：hub 出了新版不会提示，要关注 [GitHub Releases](https://github.com/anycon-ai/anycon/releases)。安装脚本装的 macOS / Linux 二进制可用 `anycon update` 或节点设置的「立即更新」。自动安装缺省关闭，用 `anycon config set update.auto true` 开启。用 `anycon config set update.remote false` 禁止已配对设备触发安装。安装时从 GitHub 下载并离线校验发布来源证明，细节见 [daemon.md § 24](spec/daemon.md#24-更新检查)。请求里只有 `User-Agent: anycon/<版本> (<os>; <arch>)`，没有账号、设备、节点或安装的标识；anycon.ai 的服务器和它前面的网络服务商（目前是 Cloudflare）看得到请求的 IP 地址、时间和 User-Agent，项目把这些请求记在访问日志里最多 30 天，用来按国家、版本和平台数活跃的 daemon，之后只留计数。

- 关掉：`anycon config set update.check false`（写进 `config.toml` 的 `[update] check`，热加载，不用重启），或在服务的环境里设 `ANYCON_UPDATE_CHECK=0`。已配对设备不能远程打开或关掉它（`update.check` 不在远程配置的名单里，ADR-57）
- 出站防火墙只放行 hub 的机器：不用额外放行，检查失败是安静的（debug 日志，连续 3 次失败时一行 warn），不影响别的功能；不想要那行 warn 就关掉它
- 自己从源码 `cargo build`（不带 `--release`）的二进制是开发构建，缺省不检查

## 9. 公共 hub 与 `multi` 模式

公共 hub（https://hub.anycon.ai）运行的是同一份 release，只是配置不同：`ANYCON_MODE=multi`，加上 SMTP、GitHub / Google 的 OAuth 应用、`ANYCON_ADMIN_EMAILS`、它自己选的 `ANYCON_QUOTA_*`，以及指向它的服务条款和隐私政策的 `ANYCON_TERMS_URL=https://anycon.ai/terms`、`ANYCON_PRIVACY_URL=https://anycon.ai/privacy`（登录页据此显示链接，§ 3）和 `ANYCON_SUPPORT_EMAIL=contact@anycon.ai`（「帮助与反馈」里的联系邮箱）。自建的人也可以这样配，得到一个开放注册的 hub。

`multi` 和默认的 `single` 的区别（[architecture.md § 3](architecture.md#3-运行模式)）：

| | `single` | `multi` |
|---|---|---|
| 注册 | 关闭；管理员发邀请链接（OAuth 新用户也凭邀请） | 开放：第一次邮箱验证码或 GitHub / Google 登录就建账号 |
| token 登录、邀请 | 有（bootstrap token 首次启动生成） | 没有：不生成 bootstrap token，相关路由 `404` |
| 管理员 | bootstrap 账号，加上被授予的 | `ANYCON_ADMIN_EMAILS` 里的邮箱，加上被授予的 |
| 配额 | 无 | 有 |

最小的 `multi` 启动（至少要有 SMTP 或一个 OAuth 应用，否则 hub 拒绝启动——没有 bootstrap token，没人登录得进来）：

```bash
docker run -d --name anycon-hub \
  --restart unless-stopped \
  -p 127.0.0.1:8900:8900 \
  -v ./anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com \
  -e ANYCON_MODE=multi \
  -e ANYCON_ADMIN_EMAILS=you@example.com \
  -e ANYCON_SMTP_URL=smtps://user:pass@smtp.example.com:465 \
  -e ANYCON_EMAIL_FROM='Anycon <noreply@example.com>' \
  ghcr.io/anycon-ai/hub:latest
```

用 `ANYCON_ADMIN_EMAILS` 里的邮箱登录（第一次登录就会创建账号），就是管理员；之后在 `/admin` 里可以搜索账号、看账号详情（设备、登录方式的种类、用量，只有元数据）、授予 / 取消管理员、给单个账号单独设配额、停用 / 恢复账号、踢掉它的浏览器会话、吊销它的设备、删除账号（[spec/hub.md § 2.4](spec/hub.md#24-管理-apiadmin)）。停用可以恢复，设备和数据都留着；删除不可恢复。靠 `ANYCON_ADMIN_EMAILS` 当上的管理员在页面上取消不了，要改配置。已有的 `single` 数据库可以直接切到 `multi`：账号和设备原样保留，token 和邀请登录停止工作，所以原来的管理员账号要有邮箱或 OAuth 身份才进得来。反过来切回 `single` 也行：bootstrap token 登录的账号由 `kv.bootstrap_admin_id` 记着（升级前跑过 `single` 的库沿用当时最早的管理员；记着的账号被删了就新建一个 `admin` 账号），不会因为 `multi` 里把管理员授予了别的用户就登录到那个用户的账号里。

**限制**：每个账号的上限默认是 `ANYCON_QUOTA_*` 的值（默认 10 台设备、其中最多 2 台 daemon、10 条同时在线的连接、滚动 24 小时内 20 次配对 / 接入），管理员可以给单个账号单独调高或调低其中任意几项（调低不断开已有的设备和连接）。公共 hub 用的数字以它自己的配置为准，用户在「账号设置 → 配额」里看得到。达到设备数或 daemon 数上限时，新的配对或接入被拒绝并提示；达到连接数上限时，新的连接被拒绝；都不影响已有的。客户端通过 `auth_ok.quota` 和 `quota_update` 看到当前用量（[protocol.md § 8](protocol.md#8-控制消息hub--设备)）。不限制中继流量；预览流量另有按账号的限速（`ANYCON_PREVIEW_BYTES_PER_MIN`）。

公共 hub 不开启离线队列，因此不暂存任何数据：节点离线时消息留在你的客户端本地，节点上线后自动重发。

dev server 预览用 `aiplace.app`（`https://<label>.aiplace.app`），每个账号的预览流量另有限速；预览内容经 Noise 隧道，公共 hub 只转发密文。

登录方式：邮箱验证码、GitHub、Google，取决于它配了哪些。不提供 token 登录，没有密码；passkey 还没实现。hub 数据库里关于你的有显示名、邮箱（你绑定的，或 GitHub / Google 声明已验证的）、关联的 GitHub / Google 账号的提供方和稳定用户 ID（不存用户名、头像和 access token）、设备列表（每台设备最近一次被看到的时间，和那时连接来源 IP 的前缀：IPv4 的前 24 位、IPv6 的前 48 位，不是完整 IP，只留最近一次，在线时每 10 分钟更新）和审计记录。这个前缀随设备记录保留，吊销的设备也一样（不再更新），删除账号时一起删掉。

**删除账号**：用户可以在「账号设置 → 个人资料」自己删（需要 10 分钟内登录过，否则先退出再登录一次），管理员可以在 `/admin` 删别人的。删除会立刻断开这个账号的所有连接，并从 hub 删掉它的设备、配对、登录方式、推送订阅和审计记录，只留一条没有 IP 的删除记录；节点上的会话历史不受影响，节点要接入别的账号或 hub 得重新配对。

建议正式使用自建。**用公共 hub 的 Web UI = 信任它的运营者不会下发恶意前端代码**（见 [SECURITY.md](../SECURITY.md) 的「已知限制」）；隐私敏感的使用请自建，或用 CLI / SDK 连公共 hub。经公共 hub 配对时用默认的 16 位短码（不要加 `--short`），8 位短码面对恶意 hub 有离线穷举的残余风险（[ADR-29](decisions.md#adr-29-短码不经过-hub)）。
