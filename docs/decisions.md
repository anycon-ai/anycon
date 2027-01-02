# 决策记录

每条记录：做了什么决定、为什么、否掉了什么。新决定追加在末尾，推翻旧决定时在旧条目加「已被 ADR-N 取代」而不是删除。

---

## ADR-1 定位：连接层，不是开发环境

**决定**：anycon 是 agent 的连接层（"Tailscale for agents"），不做 IDE、终端、diff、PR、issue 看板、worktree 编排。

**原因**：完整的 agent 开发环境已经有成熟的开源方案，正面竞争没有意义。「薄、协议优先、agent 无关」这个定位目前没有人把它做成核心。

**否掉**：做成大而全的开发环境。

**已被 [ADR-34](#adr-34-web-ui-是开发者客户端体验对齐-claude-桌面版每个会话可以有自己的-worktree) 部分修订**：「薄」只约束连接层（hub + 协议）；Web UI 面向开发者，体验对齐 Claude 桌面版——每会话 worktree、只读 diff、同步 base、经 agent 开 PR。终端、远程 shell、编辑器、经 hub 反代 dev server 仍然不做（dev server 预览改为 Noise 隧道里的端口转发，见 [ADR-39](#adr-39-预览-dev-servernoise-隧道里的端口转发)）。

**已被 [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 部分修订**：「不做 issue 看板」收窄为不做标签、里程碑、看板视图和外部 issue 同步；按节点的个人清单要做。

**[ADR-79](#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行) 实现后部分修订**：「不做远程 shell」收窄为不给已配对设备直接执行命令或改文件的入口。daemon 会为它自己拥有的会话、在它自己的放行和审批之后，执行借来的 agent 的工具调用。

**已被 [ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 部分修订**：daemon 支持块结构的流程，按人保存的定义让几个 agent 在一个清单项上接力。自由连线的图、编排用的表达式语言、由 agent 充当协调者的编排和 agent 之间直接传消息仍然不做。

---

## ADR-2 自建优先，公共托管为辅

**决定**：鼓励自建。anycon.ai 提供有资源限制的公共 hub 作为试用入口，不以盈利为目标。

**原因**：目标用户是开发者，自己有服务器。公共 hub 降低第一次上手门槛。

**否掉**：以 SaaS 为主的模式；带「禁止他人托管同名服务」等附加条款的开源协议。选 Apache-2.0。

---

## ADR-3 容器不含 TLS / 反代

**决定**：hub 容器只监听明文 HTTP 端口。ACME、nginx、域名由用户处理。

**原因**：用户已有反代方案，内置会冲突。保持容器单一职责。

**否掉**：内置 ACME（Caddy 式）。曾考虑过，后放弃。

---

## ADR-4 一个 hub 二进制，两种模式

**决定**：`single` 和 `multi` 是同一份代码的配置项。数据模型从第一天是多租户形态。

**原因**：避免维护两套代码；公共 hub 跑的和用户自建的是同一份 release，本身就是信用。

---

## ADR-5 会话历史存 daemon，hub 只中继

**决定**：hub 不存任何内容，只存账号、设备、路由和密文队列。历史、附件、搜索索引都在 daemon 的 SQLite 里。

**原因**：
- hub 手里没有值得偷的东西，公共托管的法律与运维风险最小
- E2E 的复杂度大幅下降：密钥持有方是 daemon，不需要账号级密钥、恢复短语、跨设备密钥同步
- 目标用户的机器本来就常开，历史放家里合理

**代价**：daemon 离线时客户端只有本地缓存，看不到全部历史。文档明确写出。

**否掉**：
- hub 存明文历史——功能最全（服务端搜索、看板、多端同步都容易）但公共托管时 hub 持有用户的代码和密钥
- hub 存密文历史 + 账号级密钥——曾作为方案讨论，需要扫码传密钥 + 恢复短语两套机制，复杂度过高

---

## ADR-6 E2E 在 v0.1 就做

**决定**：Noise 协议端到端加密从 v0.1 开始，不做可选。

**原因**：在 ADR-5 的架构下 E2E 的增量成本很低（一次配对握手）；公共 hub 要开，没有 E2E 不敢让人用；「hub 看不到内容」是最容易讲清楚的卖点。（精确表述和例外——Web 代码由 hub 下发、hub 看得到元数据——见 [ADR-32](#adr-32-如实声明web-客户端代码由-hub-下发)。）

**曾否掉又捡回来**：中间一度决定 v0.1 不做 E2E、只做「payload 当不透明 blob」的纪律，理由是 hub 存历史模式下 E2E 太重。换成 daemon 存历史后重新评估，成本降到可接受。

---

## ADR-7 两层协议

**决定**：外层信封（hub 可见，MessagePack）+ 内层 JSON-RPC 2.0（Noise 密文）。

**原因**：hub 的可见性边界就是分层边界；内层随便改 hub 不用发版；JSON-RPC 的 request/response/notification 三种语义正好够用，不自己发明信封。

**否掉**：自定义 RPC 格式；gRPC（浏览器支持差，且 hub 不需要理解内层）。

---

## ADR-8 配对用 Noise XX + PSK，重连用 IK

**决定**：首次配对 `Noise_XXpsk3`，PSK 由带外短码派生；重连 `Noise_IK`。

**原因**：XX 允许带内交换公钥，psk3 让没有短码的 hub 无法完成握手，从而无法做中间人。IK 一个往返，重连快。（短码的来源和残余的离线穷举风险见 [ADR-29](#adr-29-短码不经过-hub)：最初的实现里短码由 hub 生成，这句话当时并不成立。）

**否掉**：
- 账号级身份密钥（见 ADR-5）
- 自己拼 x25519 + chacha——用 snow，不手写握手
- TLS 客户端证书——浏览器体验差

---

## ADR-9 文件夹即项目

**决定**：daemon 的 workspace 根目录下每个一级子文件夹就是一个项目，不需要注册。客户端可直接新建、克隆、重命名、回收站。

**原因**：「先在机器上打开/注册项目才能远程操作」是明确不想要的体验——用户在手机上应该能从零克隆一个仓库并开始工作，全程不碰那台机器。推导元数据而不是存储，不会有幽灵项目。沙箱边界天然存在。

**否掉**：项目注册表；允许 workspace 外的任意路径。

**已被 ADR-33 部分修订**：根目录下的文件夹仍然不需要注册；另外允许把 `workspace.link_roots` 之内的已有目录关联为项目。

**已被 ADR-45 部分修订**：「workspace 根目录」可以不止一个：主根加 `workspace.extra_roots`，每个根下的一级子文件夹都是项目。

---

## ADR-10 Monorepo

**决定**：Rust workspace + bun workspace + uv workspace 共存于一个仓库。官网和社区 adapter 单独仓库。

**原因**：协议类型是唯一真源，所有消费者必须和它在一起；hub 与 daemon 版本耦合，一次 tag 出所有二进制；兼容矩阵在一个 CI 里跑。同类的多组件项目普遍采用 monorepo。

**否掉**：按语言或组件拆仓库。

**[ADR-94](#adr-94-官方插件放到独立仓库) 部分修订**：官方平台插件和插件 SDK 也放单独仓库，和社区 adapter 一样。

**[ADR-95](#adr-95-hub-和-web-ui-单独编号单独发布) 部分修订**：hub（含 Web UI）有自己的版本号和标签，不再和 daemon 一起发布。代码仍在这个仓库。

---

## ADR-11 axum 而非 actix-web

**决定**：axum。

**原因**：tower 中间件生态（限速、超时、压缩、trace）对公共 hub 直接可用；tokio 团队维护；生态示例默认按 axum 写。性能差距对本项目无意义。

---

## ADR-12 sqlx 双后端，trait 抽象

**决定**：`Store` trait，`SqliteStore` 和 `PostgresStore` 两个实现，两套 migration。v0.1 只实现 SQLite，trait 从第一天就有。

**原因**：公共 hub 可能需要 Postgres；`sqlx::Any` 没有编译期检查且功能受限。

**否掉**：`sqlx::Any`；只做 SQLite；sea-orm（抽象层用不上）。

**实现**（v0.2）：`PostgresStore` 和 `SqliteStore` 实现同一个 `Store` trait，`ANYCON_DATABASE_URL` 的协议头选后端（`postgres://` / `postgresql://` 是 Postgres，没设或 `sqlite:` 是 SQLite）。两套迁移目录 `migrations/sqlite/`、`migrations/postgres/`，编号和名字一一对应，以后两边按同一个编号各加一份，Postgres 一侧用 `BIGINT` 毫秒时间戳、`BOOLEAN`、`GENERATED ALWAYS AS IDENTITY`（类型映射见 `migrations/postgres/0001_init.sql` 开头）。「先查再写」的逻辑在 SQLite 里靠唯一的写者天然串行，在 Postgres 里逐处换成行锁（`FOR UPDATE` / `FOR NO KEY UPDATE`）、advisory 锁或唯一约束，撞上死锁时整个事务重试，逐项对照在 [hub.md § 8.1](spec/hub.md#81-存储后端sqlite-和-postgres)。两个实现由同一套测试验证（`crates/hub/src/store/conformance.rs`；Postgres 那一遍设 `ANYCON_TEST_POSTGRES_URL` 才跑，CI 在 Postgres 18 上跑）。Postgres 只换存储：路由表、配对撮合和限速计数仍在进程内存里，hub 仍然只能跑一个实例。SQLite 和 Postgres 之间没有自动迁移数据的工具。

---

## ADR-13 Web UI 不依赖 TS SDK

**决定**：Web UI 和 `@anycon/sdk` 只共享 `packages/protocol`（类型 + 编解码），各自写传输和状态层。

**原因**：避免 SDK 的 API 被 UI 需求牵着走。共享类型足以防止协议漂移。

**否掉**：Web UI 用 SDK 作为唯一通信层。

---

## ADR-14 自己写组件，行为层用 Radix

**决定**：视觉组件自己写，Tailwind 样式，Radix Primitives 承担可访问性行为。

**原因**：不喜欢 shadcn 的视觉；可访问性细节（焦点陷阱、键盘导航、定位）不值得自己踩坑。

---

## ADR-15 Python ≥ 3.12

**决定**：`requires-python = ">=3.12"`，CI 跑 3.12 / 3.13 / 3.14。

**原因**：3.10 于 2026-10 EOL；3.11 的 TaskGroup / ExceptionGroup / tomllib 要用；3.12 新泛型语法，生命周期到 2028-10；目标用户用 uv，系统 Python 版本不构成门槛；abi3 wheel 一份覆盖所有版本。

---

## ADR-16 crypto 一份实现，三种产物

**决定**：`crates/crypto` 编译为 Rust crate、wasm、Python wheel。

**原因**：Noise 握手三端都要跑，一份实现握手永远对得上。

**否掉**：TS 用 `@noble/*`、Python 用 `pynacl` 各写一遍——省构建复杂度但多两处可能出错的地方。

---

## ADR-17 daemon 与 CLI 合一

**决定**：`anycon` 一个二进制，`anycon daemon` 启动守护进程。

**原因**：用户少装一个东西；daemon 和 CLI 共享配置、密钥和协议代码，分开反而要处理两者的版本一致性。

---

## ADR-18 不走 PTY

**决定**：所有 adapter 走 agent 的结构化事件流（JSONL / JSON-RPC / ACP），不模拟终端。

**原因**：目标 agent 全部提供结构化输出；PTY 会把 anycon 拖向终端模拟器，违反 ADR-1。

---

## ADR-19 私有开发期要短

**决定**：仓库在 v0.1 happy path 跑通、基础文件齐全后即转 public，不等稳定版。公开与宣发分开。

**原因**：核心卖点是可信可自建，代码早公开本身是信用；安全设计越早被挑毛病越好；早期 issue 是最便宜的需求验证。

---

## ADR-20 积压消息合并为一个 turn

**决定**：daemon 重新上线后，同一会话内积压的 `session.send` 合并成一条用户消息交给 agent，只触发一个 turn。离线队列限制改小（50 条 / 256 KiB / 1h），定位为扛短暂中断。

**原因**：逐条喂给 agent 的 token 开销是 N 倍，且「先做 X」「算了」这种序列会被真的执行。合并后 agent 看到完整语境，自然处理撤回与重复发送。成本落在用户的 LLM 账单上，不是 hub 上，所以必须在 daemon 侧解决，与队列放在哪无关。

**否掉**：
- 逐条交付——token 浪费
- 取消 hub 队列、改为客户端本地排队——hub 更薄，但手机发完锁屏后 Mac 醒来也不会有动作，牺牲了「随时调用」的体验（**此项已被 ADR-21 部分推翻**：客户端本地排队成为默认，hub 队列降为可选）
- 大队列、长 TTL——队列不是为长时间离线设计的，积压越多合并后的 turn 越大

---

## ADR-21 hub 离线队列默认关闭

**决定**：hub 默认不暂存任何信封。对端离线时回 `undeliverable`，消息留在客户端本地标记「未发送」，对端上线后客户端自动重发。hub 侧队列保留为可选功能（`ANYCON_QUEUE_ENABLED`），公共 hub 不开启。

**原因**：
- 「手机发完锁屏、Mac 醒来自动执行」这个场景实际需求很小，不值得为它让 hub 带存储
- 关闭后 hub 不碰任何消息字节，隐私承诺从「只暂存密文」变成「连密文都不存」
- 用户发消息时看得到节点离线状态，自己决定等还是走
- 合并 turn 的逻辑（ADR-20）对客户端重发的突发消息同样生效，token 问题不因队列关闭而回来

**取代**：ADR-20 中「否掉客户端本地排队」的部分。

---

## ADR-22 账号登录方式与身份模型

> 其中密码、TOTP、二次验证和 `single` 模式登录集合的部分已被 ADR-23 取代；公共 hub 登录集合、身份模型、SMTP 仍有效。
>
> 部分被 [ADR-40](#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定) 取代：OAuth 关联规则里「未验证的邮箱先走邮箱验证码再关联」——实现时改为未验证的邮箱从不参与匹配，也不会成为账号邮箱。

**决定**：

- 公共 hub（`multi`）的登录方式：**邮箱验证码、GitHub、Google、passkey**。不提供密码
- 自建 hub（`single`）：密码 + passkey/TOTP、passkey 免密登录；配置了 SMTP / OAuth 后同样可用邮箱验证码、GitHub、Google（密码 + TOTP 已被 ADR-23 取代为 token）
- 登录方式由配置决定，不由模式决定。模式只管注册是否开放、配额是否启用、是否允许密码（补充 ADR-4；「是否允许密码」已被 ADR-23 改为「是否允许 token」）
- 二次验证：密码登录**必须**绑定 passkey 或 TOTP；passkey、GitHub、Google 登录不再要求；邮箱验证码登录可选。公共 hub 不默认强制（已被 ADR-23 取代：不再有二次验证）
- 一个账号挂多个身份：`identities(provider, subject, account_id)`，`subject` 是 provider 的稳定用户 ID。表结构从 v0.1 就有，登录流程 v0.2 实现
- OAuth 首次登录的关联规则：按 `(provider, subject)` 匹配；没有则看 provider 是否声明邮箱已验证——已验证且与现有账号邮箱相同就自动关联，未验证先走邮箱验证码
- 邮件只走 SMTP（lettre），不接任何厂商的 HTTP API
- 验证码：6 位数字、10 分钟、错 5 次作废、同邮箱 60 秒一次、按 IP 和邮箱双重限速

**原因**：

- 只有 GitHub 一个入口，不想关联 GitHub、或 GitHub 账号出问题的人就进不来。邮箱是唯一通用的身份，也是合并多个登录方式的主键
- 公共 hub 面向全球用户，Google 是 GitHub 之外覆盖最广的身份。OAuth 框架搭好之后多一个 provider 成本很低
- 账号权限很小（architecture.md § 5.6），登录门槛不必高。GitHub 已经强制 2FA，hub 再强制一次是双重摩擦
- 公共 hub 不要密码：没有密码就没有重置流程、撞库、泄露库比对这些事
- 自建 hub 可能没有邮件服务，密码是零配置的兜底；passkey 则是不想要密码的人的免密路径（已被 ADR-23 取代：零配置兜底改为 token）
- 按 provider 稳定 ID 而不是邮箱或用户名匹配，因为后两者可以改。未验证邮箱自动关联是经典的账号接管漏洞
- SMTP 是所有邮件服务商的公分母——Resend、SES、Postmark 都提供 SMTP 端点；接 HTTP API 等于每家写一份
- 登录方式和模式解耦，`single` 模式的自建用户想用 GitHub 登录也能用，不用为此开 `multi`

**否掉**：

- 只做 GitHub OAuth（原 v0.2 方案）
- 公共 hub 提供密码登录
- 魔法链接（magic link）——跨设备、跨浏览器打开会丢会话，邮件客户端预抓取会把链接消耗掉；验证码在哪里输都行
- 在 OAuth 登录之上再强制 passkey/TOTP
- 解析 Google 的 `id_token`——用 access token 调 userinfo 就够，省掉 JWKS 和 JWT 校验
- 账号级密钥、把登录身份和 E2E 密钥绑定（见 ADR-5，登录和加密是两件事）
- 厂商邮件 HTTP API

---

## ADR-23 token 登录与局域网双 origin

**决定**：

- 删除密码和 TOTP。`single` 模式的零配置登录方式改为 **token**：设置了 `ANYCON_ADMIN_TOKEN` 就用它；没设置则首次启动生成一个，写入 `/data/admin-token`（0600）并打印到日志。它取代原来的「一次性 setup 链接」
- 登录页粘一次 token 换长期 session cookie，之后这个浏览器不用再粘
- 账号设置里可为任何账号生成 token，只展示一次，库里存哈希。配置里的那个只是管理员的 bootstrap token；受邀者也可以走 token
- 丢了所有 passkey 的恢复出口就是改 `ANYCON_ADMIN_TOKEN` 重启。不需要 reset-admin 命令
- token 登录只在 `single` 模式；`multi` 不提供。模式管的三件事变为：注册是否开放、配额是否启用、是否允许 token 登录
- 不再有「二次验证」概念。passkey 是免密登录方式之一，不是第二因素
- `single` 模式下只用 token 的账号可以没有邮箱；邮箱在绑定邮箱验证码或 OAuth 身份时才需要
- **局域网 IP 访问是一等场景**：hub 跑在家里，家里走 `http://<局域网 IP>:8900`，出门走公网域名。两个 origin 都要能用
- hub 侧对双 origin 的处理：cookie 的 `Secure` 按请求协议决定，不设 `Domain`；WebSocket Origin 校验接受 `ANYCON_PUBLIC_URL` 和请求自身的 Host；私有网段和 localhost 的 http 自动放行，不加配置项；`ANYCON_PUBLIC_URL` 仍是公网域名，OAuth 回调、配对链接、WebAuthn RP ID 只用它，Host 头不用于生成任何链接
- 接受的代价：IndexedDB 按 origin 隔离，同一浏览器在两个 origin 上是两台设备，配对两次；passkey、GitHub、Google 只在 https 公网域名可用；PWA 和 Web Push 按 origin
- 文档推荐家里也用公网域名（一个 origin），局域网 IP 作为支持但有代价的方式

**原因**：

- token 是自建工具的通行做法（notebook 服务、家庭自动化网关、各类自托管面板都这么登录）：零依赖、零向导、明文 HTTP 下可用
- 密码只剩「零配置兜底」一个角色，token 做得更好，顺带删掉 argon2、totp-rs、改密码、忘记密码、二次验证规则一整套
- passkey 在局域网 http 下不可用——WebAuthn 要求安全上下文，RP ID 也不能是 IP——所以局域网必须有 token 这类方式
- 局域网明文下 token 会被同网段看到，但内容层仍是 Noise E2E，泄露的只是登录态，账号权限本来就小
- 两个 origin 是浏览器同源策略决定的，hub 绕不过去；手机在家也走公网域名就没这个问题，双 origin 只影响家里的电脑
- 自动放行私有网段而不加配置项：局域网访问是主场景之一，不应该要用户多配一个变量才能用

**否掉**：

- 密码 + TOTP（ADR-22 的 `single` 方案）
- 为局域网签自签名证书或 mkcert 让 passkey 可用——每台设备装 CA，摩擦太大；想要一个 origin 的人直接用公网域名
- 跨 origin 共享 Noise 密钥（导出导入）——多一套机制换少配对一次，不值
- 从 Host 头生成任何链接——经典的 Host 头投毒；Host 只用于 Origin 校验和 cookie 属性
- `reset-admin` 命令——改环境变量重启就是重置
- `multi` 模式提供 token 登录——公共 hub 上粘 token 的 UX 奇怪，邮箱验证码已经覆盖同等强度的场景

**取代**：ADR-22 中关于密码、TOTP、二次验证和 `single` 模式登录集合的部分。

---

## ADR-24 客户端不内置任何 agent 知识

**决定**：

- 「本机装了哪些 agent、哪个能用、能选什么模型、每个模型能开什么思考等级、有哪些权限模式、还有什么选项」全部由 daemon 探测后以 `AgentInfo` 声明（`agent.list`），Web / CLI / SDK 按 schema 渲染
- **思考等级挂在模型上**，不是全局枚举：不同模型支持的等级不同，有的不能关
- **权限模式是各 agent 自己的集合**（Claude Code 六种、Codex 收成四档、ACP agent 自定义），只附一个 `risk: safe | normal | dangerous`；不归一成固定几个值
- 其他 agent 特定选项走通用 `ConfigOption`（select / bool / text）透传
- 结构见 [spec/daemon.md § 5–6](spec/daemon.md#5-agent-探测与能力声明)

**原因**：agent 和模型每月都在变，客户端不应该为「多了一个模型」发版；各 agent 的权限语义本来就不同，强行归一会丢信息或误导；「按模型的思考等级、agent 自己的模式集合、通用的选项开关」这个形态在同类工具里已经验证可行；ACP 的 `configOptions` 也是这个思路。

**否掉**：Web 内置模型表；全局 `effort` 枚举；把权限模式归一成 ask / accept_edits / plan / auto 四个值。

---

## ADR-25 Claude Code 走 stream-json 的控制通道，不做 Agent SDK sidecar

**决定**：Claude Code adapter 用 `claude -p` 的双向 stream-json，权限请求、中断、改模型、改权限模式走 `control_request` / `control_response`。备选方案是文档化的 `PreToolUse` http hook，实现时若控制通道不稳则切换并记 ADR。

**原因**：控制通道是官方 Agent SDK 和 CLI 之间的实际协议，SDK 依赖它，不会无迁移路径地 break；用 Agent SDK 做 sidecar 要用户装 Node，违反 ADR-17；http hook 要往用户的 settings 文件写配置，侵入性更大。风险对策：锁定支持的 CLI 版本区间、用 `system/init.capabilities` 做特性检测、用录制流回放测试。

**否掉**：Agent SDK sidecar；PTY（ADR-18）；只用 `--permission-mode` 不做交互审批。

---

## ADR-26 Codex 走 app-server，不用 exec

**决定**：Codex adapter 只驱动 `codex app-server`（stdio JSON-RPC）。一个常驻进程服务所有 Codex 会话（v0.1 已修订为每会话一个进程，见下面的修订）。

**原因**：`codex exec` 在无头模式下写死 `approval_policy = never`，无法把审批交给人，而「审批」是 anycon 的核心场景；app-server 有 `model/list`（含每个模型的 reasoning effort）、`item/*/requestApproval`、`turn/interrupt`、`turn/steer`、`thread/resume`、`thread/list`，控制面完整。app-server 官方标 experimental，对策是 CI 用 `codex app-server generate-json-schema` 按版本生成 schema 做编译期校验。

**否掉**：`codex exec --json`；经 `codex-acp` 封装走 ACP（少一层控制，多一个 npm 依赖）。

**2026-10 修订（v0.1 实现）**：v0.1 改为**每个 anycon 会话一个 `codex app-server` 进程、进程里一个 thread**，生命周期和 Claude Code 的进程一样由 `sessions.idle_timeout` 管（空闲退出、下次 `thread/resume`）。原因：① 进程的 env 是整个进程共享的，共用进程就没法给每个会话不同的 env（`capabilities.env`）；② 一个会话的 app-server 卡死或崩溃不连累别的会话；③ 和现有 `AgentHandle` 一一对应，daemon 的并发上限、空闲回收、关停逻辑不用为 Codex 开特例。代价是多个会话同时活着时多占几个进程的内存（`sessions.max_concurrent` 默认 6）。共用进程留到确有需要时再做（adapter 内部的事，不影响协议）。

---

## ADR-27 本机 CLI 走 Unix socket

**决定**：daemon 开 `~/.anycon/daemon.sock`（0600），本机 CLI 通过它调用和内层协议相同的 JSON-RPC，不经 hub、不做 Noise。CLI 在别的机器上时作为普通设备经 hub 连接。

**原因**：在 daemon 所在机器上断网也要能 `anycon send`；本机管理命令（`pair`、`devices`、`doctor`、`export`）不该依赖 hub 在线；socket 权限就是认证，和 Docker、Tailscale 的做法一致。

**否掉**：CLI 永远经 hub；daemon 开本机 HTTP 端口（要处理 token，且暴露面更大）。

**补充（ADR-42）**：Windows 上同一个通道是命名管道 `\\.\pipe\anycon-<hash>`，权限靠管道的属主和 DACL（只有当前用户），不靠文件权限位；客户端连上之后先核对管道属主是不是自己。

---

## ADR-28 会话事件只发给 watcher

**决定**：客户端 `session.watch` 后才收该会话的 `session.event`；列表级变化（标题、状态、待审批数）以 `session.changed` 发给所有在线客户端；`permission.request` 发给所有在线客户端。

**原因**：daemon 对每个客户端单独加密，事件不是广播而是逐个发，N 个客户端 × M 个活跃会话的 token 级增量会白白消耗手机流量和 daemon CPU；审批要能在列表页完成，所以权限请求例外。

**否掉**：所有事件广播给所有在线客户端。

---

## ADR-29 短码不经过 hub

> 「否掉：PAKE」已被 [ADR-36](#adr-36-账号内接入账号负责路由daemon-负责开门) 推翻：CPace 用在账号内接入；短码配对本身不变，8 位短码之后由接入码取代。

**决定**：配对短码由 daemon 本地生成，永远不发给 hub。两端各自做**一次** `Argon2id(短码, salt = "anycon-pair-v2", m = 64 MiB, t = 3, p = 1)`，输出的前 8 字节是 `match_id`（交给 hub 撮合），后 32 字节是 PSK（`derive_pair_secrets`）。链接里的短码放 URL fragment。握手完成且 `pair_done` 之后，daemon 经新传输发 `pair.ack`，新客户端校验后才落盘。**默认 16 位短码**（`anycon pair`、链接、二维码、Web「添加设备」都是）；8 位（`--short`）只给自建 hub 上手输用。

**原因**：第一版实现里短码由 hub 生成、joiner 又把短码明文交给 hub，hub 因此知道 PSK，能对每次配对做中间人——与 README 的核心承诺直接矛盾。match_id 让 hub 只能撮合不能直接拿到 PSK；`pair.ack` 让 hub 伪造 `pair_done` 也骗不到客户端落盘。

**2026-10 修订**：第一版 match_id 是 HKDF-BLAKE2s，几微秒一次。match_id 是短码的确定函数，hub 在 `pair_begin` 时就拿到它，可以**离线**穷举 8 位短码（2^40，GPU 上分钟级）甚至预计算整张表，猜中就有 PSK，`pair.ack` 挡不住（它用的就是那把 PSK）。所以：① KDF 换成 Argon2id（每次猜测 64 MiB 内存、约 0.1 s，8 位全空间约数千核·年；wasm 端一次约 0.1–1 s，可接受）；② 默认 16 位短码（2^79，不可行）；③ 文档如实写：8 位只适合自建 hub。盐仍是全局常量——两端只有短码这一个共享秘密，没有地方传随机盐，这是 Argon2 代价必须付的原因。

**残余风险**：拿到 match_id 的恶意 hub 对 8 位短码仍可穷举，只是贵；而且盐是全局常量，所以一次约十几 GPU·年的投入可以预计算整张「match_id → 8 位短码」表，之后对该 hub 上**所有**用 8 位短码的配对都是查表——这就是默认改成 16 位、8 位只留给自建 hub 的原因。被动窃听者不行（握手记录没有临时私钥就无法验证猜测）。彻底解决要换 PAKE，v0.2 评估 CPace。

**否掉**：PAKE（CPace / SPAKE2，三端都要再实现一套，v0.1 不做）；短码含 hub 可见的路由前缀（hub 仍可见部分熵，不如 hash）；每次配对随机盐（没有带外通道传它）。

---

## ADR-30 内层分片与大小上限

**决定**：`data` 信封 body 加 1 字节框架头：整条 / 分片 / 重置。一条 RPC 的 Noise 密文超过约 200 KiB 时按 `msg_id / index / count` 分片，接收方拼完再解密；任何一片丢失即传输失步，接收方发重置、重新握手。hub 丢弃超限信封时回 `dropped { too_large }`。daemon 同时限制单条消息：`session.history` 按字节分页（≤ 192 KiB，`has_more`）、`tool_result.output` 超过 64 KiB 截断保留头尾。

**原因**：hub 对单信封有上限（防御性，默认 256 KiB），而真实 Claude Code 会话的一页历史轻易超过，导致会话页永远打不开（已复现）。分片让上限只约束信封不约束消息；daemon 侧限制避免无意义的巨型消息。

**否掉**：把 hub 上限调到几 MiB（背压缓冲 4 MiB 就没意义了）；只做 daemon 侧截断（任何一条大事件都会复现问题）。

---

## ADR-31 会话 env 默认关闭

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：`permissions.allow_session_env` 和 `session_env_allow` 可以在已配对设备上改，往松的方向（打开开关、加条目）要节点口令；`agents.*.env` 仍然只能在机器上改。下文「运维配置」不再等于「只能在机器上」。

**决定**：`session.create.settings.env` 默认被拒绝（`permissions.allow_session_env = false`）。开启后，一个键要同时满足三条才接受（实现按 ②→①→③ 的顺序检查，所以黑名单键即使写进了允许列表也先按「黑名单」报错）：① 在运维配置的允许列表 `permissions.session_env_allow`（精确键名或 `PREFIX_*`，默认空；`anycon_agent_api::env_key_in_allowlist`）；② 通过 `anycon_agent_api::env_key_allowed`（合法标识符、不在 `ENV_PROTECTED`、不命中黑名单）；③ 不覆盖 `agents.*.env` 里运维配置的键。值 ≤ 8 KiB、≤ 64 个。每次设置都进审计（只记键名）。

**原因**：已配对客户端本来只能在审批下行动；能随意设 env 就能绕过审批执行代码（`BASH_ENV`、`LD_PRELOAD`）或把 prompt 和凭证改发到别处（`ANTHROPIC_BASE_URL`）。

**2026-10 修订**：第一版只有黑名单，复验实测 `SHELLOPTS=xtrace` + `PS4='$(…)'`、`LESSOPEN='|…'` 都能执行命令，而它们都不在名单上——黑名单显然枚举不全，「合理需求无法枚举」的理由反过来也成立。所以改成**允许列表为主、黑名单兜底**：运维明确写出允许哪些键，黑名单只防手滑（并补上了复验列出的那批）。对绝大多数部署，正确配置就是不开。

**否掉**：只有黑名单（枚举不全）；完全不过滤；按值过滤（值的语义取决于键）。

---

## ADR-32 如实声明：Web 客户端代码由 hub 下发

**决定**：威胁模型、README、SECURITY.md 都明说两件事：（1）E2E 保护的是会话内容对 hub 不可见，hub 看得到元数据（设备、时间、大小、谁连谁）；（2）Web UI 的代码由 hub 下发，所以用 Web UI 的人信任 hub 的运营者。去掉「hub 永远看不到内容」「hub 什么都看不到」这类绝对表述，改成「hub 只看到元数据」。缓解办法：自建 hub；隐私敏感场景用 CLI / SDK；hub 下发严格 CSP；自建时钉住发布版本。8 位短码经不信任的 hub 配对时有离线穷举的残余风险（ADR-29），用 16 位长码。

**原因**：用公共 hub 或被入侵的 hub 访问 Web UI 时，hub 可以下发改过的 JS 读走 IndexedDB 里的私钥和明文缓存，E2E 对这类用户实际失效。「服务器下发前端」是这类方案的固有限制，不是能在协议层修的东西，但文档不该让用户以为不存在。

**否掉**：
- 把 Web UI 与 CLI / SDK 说成同等可信
- v0.1 就上 SRI 当解决办法：hub 下发的 `index.html` 里的 SRI，HTML 和子资源来自同一个 hub，只防 CDN 篡改子资源，防不了下发 HTML 的那一方；SRI 要配合独立于 hub 的分发渠道才有意义
- 只做浏览器扩展：体验代价太大，手机上用不了

**后续**（不在 v0.1）：签名的发布包 + SRI，配合独立分发（浏览器扩展 / 桌面壳 / 钉住版本的 PWA 壳）；自建 hub 提供「校验 `web/dist` 与官方 release 哈希一致」的命令；PAKE 取代短码 PSK。

---

## ADR-33 关联本机已有目录为项目

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：`workspace.link_roots` 可以在已配对设备上改，加条目（放宽）要节点口令，删条目或清空不要；`workspace.root` / `extra_roots` 仍然只能在机器上改。下文里「`anycon config set workspace.link_roots …`」的提示仍然有效，只是不再是唯一的办法。

**决定**：除了「根目录下的一级子文件夹」（ADR-9），客户端还可以用 `workspace.link { path, name? }` 把本机一个**已有目录**关联为项目（`Project.kind = linked`），不移动、不复制。daemon 只记「名字 → canonicalize 后的绝对路径」（SQLite `linked_projects` 表）。

- **范围**：只能关联 `workspace.link_roots`（默认 `["~"]`，热加载）之内的目录；列表为空 = 关闭这个功能（`workspace.link` / `workspace.browse` 返回 `forbidden`）。不能关联：workspace 根目录里面的目录（它们已经是项目）、包含 workspace 根目录或 anycon 数据目录（`ANYCON_HOME`）的目录、anycon 数据目录里面的目录、文件系统根。所以默认配置下关联 `~` 本身会被拒绝（它包含 `~/.anycon`）。
- **选择器**：`workspace.browse { path?, show_hidden? }` 只列 `link_roots` 之内的**目录名**（不列文件、不读内容），给手机上的选择器用。
- **命名**：和根目录下的项目共用一个命名空间。关联、新建、克隆、改名、从回收站恢复、scratch 转项目遇到已占用的名字都返回 `exists`。根目录里事后被手工建出同名文件夹时，关联的项目优先（它是显式登记的，会话按名字绑定），那个文件夹不出现在列表里，daemon 记一条 warn。
- **生命周期**：`workspace.unlink { name }` 只从列表去掉，不动目录；对关联项目调 `workspace.trash` 返回 `invalid`（提示用 unlink），anycon 永远不移动、不删除关联目录里的文件。`workspace.rename` 只改关联的名字。目录被移走 / 删除后项目以 `missing: true` 留在列表里，不能新建会话，可以解除关联。fs watch 不监听关联目录（项目的增删只来自 link / unlink）。
- **边界**：`fs.list` / `fs.read` 的路径第一段是关联项目名时，其余部分相对那个目录解析、canonicalize 后不能走出它。agent 的 cwd 是关联目录本身。

**原因**：用户机器上已经有大量项目（`~/work/...`），只能用根目录下的项目意味着要么挪目录、要么在根目录里放符号链接（而指向根外的符号链接按 ADR-9 的路径安全规则是被拒绝的）。ADR-9 反对的是「先在那台机器上注册项目才能远程用」——关联仍然完全在客户端完成，不需要碰那台机器；推导元数据的做法不变，只多存一张「关联了哪些路径」的表。

**风险与对策**：关联一个目录 = 把它交给已配对设备：`fs.list` / `fs.read` 不经审批就能读里面的任何文件（只进审计），agent 在里面按所选权限模式工作——normal 风险的模式（Claude Code `acceptEdits`、Codex `workspace`）会**不经审批**改 cwd 里的文件。所以「能关联哪些目录」本身就是安全边界，规则如下（2026-10 修订）：

1. **范围**：`workspace.link_roots`（默认 `["~"]`）之内；空列表 = 关闭。**每一项都不能经过符号链接**：`~` 按 daemon **启动时**解析并固定下来的 canonical HOME 展开（之后 HOME 的 canonical 路径变了，`~` 开头的项按被忽略处理并 warn），再按系统别名（`/var` ↔ `/private/var`、`/tmp` ↔ `/private/tmp`、`/etc` ↔ `/private/etc`、macOS 的 firmlink `/System/Volumes/Data/X` ↔ `/X`，后者只对按原样大小写写出的词法路径生效，见 daemon.md § 10 的已知限制）规范化，然后**逐段 `lstat`**：任何一段是符号链接就整项忽略并 warn（「请写真实路径」）；只是大小写或 Unicode 规范化（NFC / NFD）和盘上写法不同不算链接，以 canonical 路径作为这个 root。每次请求都按这条重判，不依赖快照什么时候拍——所以事先把某个 root（或它的上级）换成符号链接，重启或热加载之后也不会生效。被忽略的项和原因（经过符号链接 / 不存在）要让客户端看得到：没有可用的 root 时错误消息里列出它们，`anycon config set workspace.link_roots …` 之后打印 daemon 的判定。
2. **隐藏目录**：从所在的 root 往下，路径里任何一段以 `.` 开头（`~/.ssh`、`~/work/.cache/x`）就拒绝（`LinkBlock::Hidden`）。要关联隐藏目录，运维把它（或它所在的隐藏目录）显式写进 `link_roots`——那一项之下的段才不算。
3. **内置拒绝表**（`LinkBlock::Sensitive`）：系统、凭证、自启动目录——`~/Library`、`~/Library/LaunchAgents`、`~/Library/Keychains`、`~/bin`、`~/go/bin`、`~/.ssh`、`~/.gnupg`、`~/.aws`、`~/.azure`、`~/.kube`、`~/.docker`、`~/.config`、`~/.config/autostart`、`~/.config/systemd`、`~/.config/gcloud`、`~/.config/gh`、`~/.config/fish`、`~/.local`、`~/.password-store`、`~/.codex`、`~/.claude`，以及 `/etc` `/private` `/System` `/Library` `/usr` `/bin` `/sbin` `/var` `/dev` `/opt` `/proc` `/sys` `/boot` `/root` `/Applications`。等于、在里面、或包含其中任何一个都拒绝；只有 `link_roots` 的某一项本身就在拒绝项 D 里面时，那一项之下不再受 D 限制（更深的拒绝项仍然生效，例如放行 `~/.config` 不放行 `~/.config/systemd`）。「本身就在 D 里面」按第 1 条规范化后的路径判断（第 1 条已经保证它和 canonical 路径一致）。拒绝表是**启发式**的：它挡常见的凭证 / 自启动位置，挡不住所有「写进去就能执行」的地方；显式放行一个拒绝项就放开了它下面的一切（表里列出的更深项除外）。推荐把 `link_roots` 收窄到代码目录（如 `["~/work"]`）。拒绝表里的目录也不能 `workspace.browse` 进去（`forbidden`），列表里显示为不可关联
4. **绝对拒绝**（不能放行）：文件系统根；workspace 根目录里面（`invalid`）或包含它；anycon 数据目录（`ANYCON_HOME`）、在它里面或包含它。「在里面 / 包含」按目录身份 `(dev, ino)` 沿祖先链判断，不按路径字符串——同一个目录的另一种写法（firmlink、大小写变体）也绕不过去。
5. **使用时复核**：每次用到关联项目（`workspace.list`、`fs.*`、新建会话、拉起 / 续接 agent、**每个 turn 开始前——包括复用还活着的 agent 进程时**；turn 进行中在**放行权限请求之前**、**插话之前**，以及每 2 秒一次的周期检查）都重新 canonicalize，结果必须**等于登记的路径**，并重跑第 2–4 条（`link_roots` 收紧后不自动解除已有关联，但第 2–4 条按当前配置判断）；不满足就当作 `missing`，这个项目所有会话的 agent 进程都被收掉（空闲的直接关，正在跑 turn 的取消后关；待答复的权限请求按拒绝处理，插话不送出），turn 以 `not_found` 结束。周期检查约每 2 秒一次，发现之后还要收进程（SIGINT 后最多 5 秒宽限再 SIGKILL），所以目录被换掉之后，agent 不经审批执行的动作最多还能持续「一个检查间隔 + 收进程的时间」；复核通过之后、答复送到 agent 之前换目录同样拦不住——这是纵深防御，不是隔离。这挡住「关联之后把目录换成指向 `~/.anycon` 的符号链接」。`fs.read` 从边界目录起逐段 `openat`（每段 `O_NOFOLLOW`），中途任何一段被换成符号链接就失败；`fs.list` 打开目录之后按句柄的真实路径复核一次。这样「检查之后、打开之前换目录」的窗口就关上了（读文件）或很小（列目录）。

`workspace.browse` 让已配对设备额外看得到 `link_roots` 之内（拒绝表之外）的**目录名**。关联和解除关联进审计（`workspace.link` 记路径）。

**ADR-34 补充**：「永远不移动、不删除关联目录里的文件」有一个例外——anycon 在关联目录里建、删它自己的 `.anycon/worktrees/<slug>`（只删库里记录过的），往 `info/exclude` 写一行 `/.anycon/`，以及 `git worktree` / `git branch` 对仓库元数据的修改。worktree 目录按本条第 5 条同样的时机复核。

**ADR-44 补充**：另一个例外——anycon 在会话的工作目录（关联目录本身，或它的 worktree）里建、删 `.anycon/attachments/<session_id>/`（只删这一个目录），文件是用户给这个会话的附件的副本；仓库的 `info/exclude` 同样写 `/.anycon/`（工作目录是仓库子目录时带上前缀）。写之前复核的时机见 ADR-44。

**否掉**：
- 用「多个 workspace 根」代替关联：根只能在配置里加整个父目录，不能从客户端挑一个目录，所以关联仍然需要。**这一条已被 ADR-45 部分取代**：v0.2 做了多个 workspace 根（配置键是 `workspace.extra_roots`，不是 `workspace.roots`），但它和关联并存，各解决一个问题——多根是运维把一整个父目录（比如外接盘上的 `projects/`）交给 anycon，关联是客户端从 `link_roots` 里挑单个目录；关联目录的规则对所有根生效，见 ADR-45
- 放开符号链接：会把「符号链接指向根外的一律拒绝」这条路径安全规则整个打开，而且符号链接要在那台机器上建
- 不限范围的关联：已配对设备就能把 agent 指到任意目录（包括 `~/.anycon` 里的设备密钥）

---

## ADR-34 Web UI 是开发者客户端：体验对齐 Claude 桌面版，每个会话可以有自己的 worktree

**[ADR-79](#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行) 实现后部分修订**：下面「不做终端、不做远程 shell」这条线的理由不变，范围收窄。已配对设备仍然没有执行命令的方法；daemon 会在自己的放行和审批之后，执行借来的 agent 的工具调用。

**已被 [ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 部分修订**：worktree 可以属于一次流程的运行，由运行里的会话依次使用。运行里每步结束时的检查点提交由 daemon 做（第 8 条的例外）。后续的 `check` 步骤将使用机器主人在本机定义的命令（ADR-82 第 11 条）。

**决定**：

ADR-1 拆成两层来看：

- **连接层（hub + 协议）不变**：薄、不碰内容、只看到元数据。本条没有任何 hub 改动
- **客户端（Web UI，以及 daemon 为它提供的 git 能力）面向开发者**，体验对齐 Claude 桌面版（Claude Code 的 Code 页）：每个会话可以在自己的 git worktree 和分支里工作、看得到相对 base 的改动、能同步 base、能开 PR

守住的三条线（是安全边界，不只是范围）：

- **不做终端、不做远程 shell**：已配对设备能直接执行命令就绕过了审批（ADR-18、cli.md § 7）。要执行命令让 agent 做，走审批
- **不经 hub 反代 dev server**：hub 会看到明文。预览本地服务只能做成 Noise 隧道里的端口转发，单独立项（[ADR-39](#adr-39-预览-dev-servernoise-隧道里的端口转发)）
- **不做编辑器**：远程场景下改代码交给 agent；diff 只读

**每会话 worktree**：

1. **入口**：`session.create.workspace = { mode: "worktree", base?, branch? }`；不带 `workspace` 就是 `local`（在项目目录本身工作，和以前一样）。线路上不猜默认值；客户端的初始选择 = 用户在这个项目上次的选择，没有就用节点配置 `worktree.default`（默认 `worktree`）。只有 `GitMeta.worktree_ready`（项目目录就是仓库顶层，且至少有一个提交）的项目可以；scratch 会话不行
2. **daemon 自己建 worktree，不用 agent 的 `--worktree`**：Claude Code 和 Codex 都有这个参数，但位置、分支命名、清理方式各不相同，ACP agent 没有。daemon 建好后把 worktree 当 agent 的 cwd，三种 adapter 一样对待，diff / 同步 / 清理只有一套
3. **位置在项目里面**：`<项目>/.anycon/worktrees/<slug>`，分支 `<worktree.branch_prefix>/<slug>`（前缀默认 `anycon`）。slug 由 daemon 从第一条消息的英文单词生成（daemon 不调模型），取不到就随机两个词；客户端可以直接给分支名。daemon 在 `<git common dir>/info/exclude` 里加一行 `/.anycon/`，不改仓库里的 `.gitignore`。放在项目里，fs 边界和 ADR-33 第 5 条的复核自然覆盖到它；放 `~/.anycon` 下会撞上「agent 不能在数据目录里工作」这条绝对拒绝
4. **被忽略的本地文件**：新 worktree 里没有 `.env`、`node_modules`、`target/`。仓库根的 `.worktreeinclude`（gitignore 语法）列出要从项目目录复制过去的未跟踪文件；只复制普通文件，不跟随符号链接，上限 10 000 个文件 / 1 GiB。**不执行任何 setup 脚本**：仓库里定义、由 daemon 直接执行的脚本是不经审批的代码执行。装依赖让 agent 做，走审批
5. **只读改动视图**：`session.diff`（相对 base 和本分支的 merge-base，或只看未提交的）、`session.git_status`（ahead / behind / 未提交 / 冲突 / 上游 / PR）。daemon 的 diff 一律 `--no-ext-diff --no-textconv`
6. **同步 base**：`session.sync_base` = base 是远端跟踪分支时先 fetch，再 `git merge --no-edit`；有未提交改动、turn 在跑时拒绝；冲突时合并停在中途，客户端一键把「解决冲突」发给 agent，或 `abort`
7. **归档 / 删除**：`WorktreeDisposal`。`auto`（默认）= 干净就删 worktree（分支上没有自己的提交时连分支一起删），有未提交改动就保留；`keep` / `remove` 显式。取消归档时按分支重建。删掉会话但保留下来的 worktree 进「没有会话的 worktree」列表，在节点设置里清理（`workspace.worktrees` / `remove_worktree`）
8. **PR**：不在 daemon 里写 PR。「提交」「创建 PR」「解决冲突」是客户端发给 agent 的快捷消息——推送和 `gh pr create` 走 agent 的审批，提交信息和 PR 描述由 agent 写，正好守住「daemon 不调模型」。daemon 只用 `gh pr view` 读 PR 状态（`include_pr`），可选在 PR 合并 / 关闭后自动归档（`worktree.auto_archive_on_pr_close`，默认关）
9. **安全**：worktree 目录和关联项目一样在每次拉起 / 每个 turn / 放行权限 / 插话前、以及周期检查里复核（逐段 `lstat` 不能有符号链接，`.git` 指针仍指向创建时的管理目录；最初还要求 `(dev, ino)` 等于创建时记下的，见下面「2026-11 修订」）；不一致就当作 `missing`，会话停下，不自动重建（目录还在就不碰）；目录已经不存在时，下一次发消息按分支重建。**不把主仓库的 `.git` 加进 agent 的可写目录**：那样 agent 能不经审批写 hooks，用户之后在终端里 `git commit` 就会执行它们；Codex 在 worktree 里提交走它自己的提权审批
10. **关联项目**：ADR-33 的「anycon 永远不移动、不删除关联目录里的文件」补一条例外：anycon 会在关联目录里建、删它自己的 `.anycon/worktrees/<slug>`（记在库里，只删记录过的），往 `info/exclude` 写一行，以及 `git worktree` / `git branch` 对仓库元数据的修改。其余文件仍然不动

**原因**：

- 用户要的是「在手机和浏览器里像用 Claude 桌面版一样用自己的机器」。hub 负责连通性，客户端体验是另一件事；ADR-1 把两者绑在一起，结果是客户端功能被「薄」这个连接层原则误伤
- 手机上的典型用法是一口气派几个任务。`sessions.max_concurrent`（默认 6）允许同一项目同时跑多个会话，它们在同一个目录里互相踩；每会话一个 worktree 是 Claude 桌面版验证过的解法（它的分支前缀设置作用于新会话，说明「每会话一条分支」是默认形态）
- worktree、diff、git 操作都在 daemon 上执行，经 E2E 到浏览器，hub 照样只看到元数据，隐私模型不变
- PR 交给 agent：daemon 里实现 push / PR 要处理凭证、PR 文本、各家 forge，等于在 daemon 里重写一遍 agent 已经会做的事

**否掉**：

- 用 agent 自带的 `--worktree`：各家不一致，ACP agent 没有
- worktree 放在 anycon 数据目录或项目旁边：前者撞绝对拒绝，后者在项目边界之外，要为它另立一套路径规则
- daemon 执行仓库里的 setup / teardown 脚本：不经审批的代码执行
- 把主仓库 `.git` 加进 Codex 的 `writableRoots`：见上面第 9 条
- daemon 自己 push、调 forge API 建 PR：凭证、PR 文本、多 forge 都要 daemon 管
- 终端面板：和 Claude 桌面版体验差得最明显的一处，但它是安全边界（见上）

**已知限制**：daemon 运行 git / gh 时（包括 Web 在 turn 结束后自动刷新的状态和改动，不只是用户明确操作时）会读仓库自己的配置，仓库配置里定义的外部命令——clean / smudge filter、merge driver、`core.sshCommand` / `core.askPass` / credential helper、`remote.*.uploadpack`——会被执行（`core.fsmonitor`、目录里的 hook、外部 diff / textconv、合并提交的签名已关。写操作先列出并禁用当前配置里的 hook，读不到完整列表则不执行，见 [spec/daemon.md § 10.1](spec/daemon.md#101-每会话-worktree)）。和 `workspace.list` 的 clean filter 限制同类。另外，worktree 模式没有扩大、但也没有消除「agent 改仓库元数据」这条面：agent 能改的 cwd 里有 worktree 的 `.git` 指针文件（「当前目录」模式下是整个 `.git/`），改了它可以让用户之后在这个目录里跑的 git 读到 agent 写的配置；daemon 在 worktree 里跑 git 或动手前都按语义核对 `.git` 指针仍指向它自己的管理目录（变了按 `missing` 处理，提示 `git worktree repair`），但这是纵深防御，不是隔离（见 SECURITY.md「不是沙箱」）。

**部分修订**：ADR-1（「不做 diff、PR、worktree 编排」改为本条的范围）、ADR-33（关联目录里 anycon 自己的 worktree 例外，见第 10 条）。

**2026-10 修订**：

- **已归档的会话不能直接发消息**（所有会话，不只 worktree 会话）：`session.send` 返回 `invalid`（`data.reason = "archived"`），先 `unarchive`。归档时 worktree 可能已经被删掉或保留着未提交的改动，归档状态下跑 turn 会绕开复核。`workspace.remove_worktree` 对还有 turn 或 agent 进程的会话返回 `busy`，不管是否归档
- **创建失败的 worktree 继续占着它的名字**：`failed` 的记录保留分支名和目录名，新会话拿 `-2`；处置 `failed` 的记录只改库，不碰磁盘和分支（失败当时已经清理过）。崩溃残局（`creating`）清理前核对没有别的记录用同一路径 / 分支
- **base 规范化**：分支写法记成完整引用名，其他表达式（`HEAD~1` 之类）只记解析出的提交，不在 worktree 里按名字重新解析
- **冷缓存**：`workspace.list` 在没有缓存时等 git 元数据算完（每个项目最多 3 秒）；超时的项目带 `git_pending: true`（`git` 为空不代表不是 git 项目，客户端保持占位、不让会话悄悄建成「当前目录」），算完之后发 `workspace.changed { updated }`，客户端重新拉
- 合并提交 `--no-gpg-sign`；`gh pr view` 用记录的分支名、参数前加 `--`

**2026-10 修订**：等审批时也不能归档（`busy`），已归档的会话不开新 turn；daemon 自己发起的归档（PR 自动归档）遇到有 turn / 等审批 / 有排队消息的会话跳过。改名时先 repair 再让会话看到新名字；`.git` 指针按语义比较（接受相对路径）；处置时发现 worktree 被换掉不再报「已删除」。base 另存展示名，合并提交信息用展示名。

**2026-11 修订**：复核不再比较 worktree 目录的 `(dev, ino)`，只要求记录建成过。设备号只在一次挂载内稳定：macOS 按挂载顺序给非根卷分配 `st_dev`（`/Volumes/…` 上的项目重启后常常换一个值），Linux 的 btrfs 子卷、LVM 也会变。结果是目录原封未动、inode 也没变，会话却被标成 `missing`（「被换掉」），而目录还在时既不重建也不处置，只能手改库恢复。去掉之后防护靠另外两层：逐段 `lstat`（挡住换成符号链接、越出项目边界），和 `.git` 指针核对（路径上换了一个真目录时，它的 `.git` 不指向这条记录的管理目录；`git worktree remove` 自己也会核对）。剩下的缺口是没记过指针的旧记录：路径上换成另一个真目录时会被当作原来的 worktree 用，但它仍在项目里面，不越过边界。

**否掉**：只比较 inode、或要求设备号等于项目目录现在的设备号（多一层判断，换来的只是「同一卷上同一路径换了个真目录」这一种情况，`.git` 指针已经覆盖）；改存卷 UUID（按平台各写一套，还要迁移）。

---

## ADR-35 附件：经 blob 通道传到 daemon，消息只带引用

> 部分被 [ADR-44](#adr-44-非图片附件落到会话工作目录) 取代：上传白名单（只收四种图片）、发送时按 agent 的 `capabilities.attachments` 核对（不收就 `unsupported`）和「原因」里的「只做图片」不再成立；后来的「任意文件（2026-10 第二次修订）」里把文件路径（数据目录里）交给 agent、`capabilities.attachments` 里用 `*/*` 的交付方式也被 ADR-44 取代——agent 不原生收的附件由 daemon 复制进会话的工作目录。blob 通道本身（分块、拉取、校验点、生命周期、总量和磁盘限制）、图片的原生传递和 Web 规整、任意文件的上传和客户端部分不变。

**决定**（附件从 v0.2 提前；最初只有图片，任意文件见文末「任意文件」和 ADR-44）：

1. **上传**：客户端把图片分块传给 daemon（`blob.put_begin` → `blob.put_chunk` × N → `blob.put_end`），daemon 落盘到 `<数据目录>/blobs/<blob_id>.<扩展名>`、记进 `blobs` 表，`put_end` 返回 `AttachmentRef`。`session.send` / `session.create` 只带 `AttachmentRef`，事件流里的 `user_message.attachments` 也只带引用。hub 没有任何改动，看到的仍然只是密文 `data` 信封
2. **分块是请求，不是通知**：每块都有答复，客户端据此显示进度、只重发失败的那一块；块按 `index` 定位（偏移 = `index × chunk_size`），可以乱序、并发（客户端最多 4 块在途）、重发
3. **下载是拉取**：`blob.get { blob_id, offset }` 分页（每段 ≤ 512 KiB），不做 daemon 推送的 `blob.chunk`。请求 / 响应天然有流控和重试；客户端只在要显示时才拉（懒加载）；daemon 不为每个客户端维护下载状态
4. **daemon 是唯一的校验点**：大小（≤ `sessions.max_attachment_bytes`）、SHA-256、文件头（magic bytes 前缀必须和声明的 mime 一致；不解码图片）、上传时的固定白名单（`image/png` `image/jpeg` `image/gif` `image/webp`）、发送时该会话 agent 的 `capabilities.attachments`、每条消息至多 20 个。消息里的 `AttachmentRef` 以 daemon 的记录为准：客户端给的 `name` / `mime` / `bytes` 和记录不一致 → `invalid`。宽高由 daemon 读文件头得出
5. **生命周期**：blob 第一次被消息引用时绑定到那个会话，随会话删除（`session.delete`）；一个 blob 只属于一个会话。没被引用的 blob 24 小时后回收；进行中的上传 10 分钟没有新块就作废；`blob.discard` 让客户端提前丢掉（用户在输入区移除了附件）
6. **交给 agent**：Codex 用 `localImage { path }`（daemon 的文件，扩展名与 mime 一致）；Claude Code 由 adapter 读文件转 base64，放进 stream-json 用户消息 `content` 数组的 `image` block（图在前、文字在后）。积压的多条消息合并成一个 turn 时，附件按消息顺序拼接
7. **Web 在上传前规整图片**：长边缩到 ≤ 2 000 px、单张通常 ≤ 1.5 MiB（硬上限 3.75 MiB，base64 后约 5 MB，Claude 的单图上限）、一条消息合计 ≤ 15 MiB，带 EXIF 的 JPEG 重编码；浏览器能解码而 agent 不收的格式（HEIC、BMP…）转成 agent 收的格式（具体规则见下面「2026-10 修订」，最初的版本只按单张算、缩到 2 048 px）。附件在选中的那一刻就开始上传，输入区显示进度；节点不在线时不能添加附件

**原因**：

- 内容只在 daemon 和客户端之间流动，hub「不碰内容」不变（ADR-1 / ADR-30）
- 消息只带引用：`session.send` 的 1 MiB、历史一页 192 KiB 的上限都不受图片影响，事件表里没有大段 base64，多台设备回放历史时只拉自己要看的图
- 只做图片（最初）：两个 adapter 都只认图片；别的文件要给 agent，放进项目目录就行——后来改了，见「任意文件」

**否掉**：

- 把 base64 直接塞进 `session.send`：撞 1 MiB 上限，历史和 FTS 里都是大块数据，重发要整张重传
- hub 存 blob（或经 hub 的 HTTP 上传）：hub 会看到明文，违背 ADR-1
- daemon 推送下载（`blob.chunk` 通知）：每个客户端都要维护下载状态和流控，客户端也没法按需拉

**代价 / 限制**：

- hub 对客户端的入站限速默认 10 MiB / 分钟，连续发几张大图会被限速——传输层自动退避重发，只是慢
- 别的设备第一次看到历史里的图要整张拉下来（没有缩略图）；Web 缓存在 IndexedDB（LRU，上限 200 MiB）
- 离线很久的「未发送」消息里的附件可能已经被 daemon 回收，重发得到 `not_found`，要重新添加

**2026-10 修订**：

- **总量上限**（原来只按单张算）。Anthropic 的限制：请求体 ≤ 32 MB，一次请求里超过 20 张图时每张长边 ≤ 2 000 px；而图一旦进了 Claude Code 的会话历史，之后每个 turn 都会带着它重发。所以三层都按总量限：Web 把图缩到长边 ≤ 2 000 px（不再是 2 048），单张超过 1.5 MiB 就有损重编码（WebP / JPEG 0.9），一条消息合计 ≤ 15 MiB；daemon 每个附件默认 ≤ 10 MiB（`sessions.max_attachment_bytes`，原来 50 MiB）、每条消息合计 ≤ 20 MiB，积压合并成一个 turn 时附件累计超过 20 个或 20 MiB 就停，剩下的作为下一个 turn；Claude adapter 一条输入的图片 base64 合计 > 30 MiB 直接拒绝、不写 stdin。**残余**：一个会话里累计的图很多时（单张约 1 MiB 的几十张），整段历史仍可能超过请求体上限，之后的 turn 失败，只能新开会话——取决于 Claude Code 自己怎么压缩历史，anycon 控制不了
- **元数据**：带 EXIF 的 JPEG 在 Web 上一律重编码（方向转正、去掉 GPS 等元数据）
- **上传让路**：每个节点同时 1 张在上传、2 块在途，「允许」「停止」之类的请求最多排在约 1.4 MB 后面（同一设备到 daemon 是一条有序的传输）
- **校验的边界**：文件头只是前缀比对（magic bytes），不解码图片；`put_end` 收尾时上传进入「收尾中」，之后的块被拒绝、已经在写的块先写完再算 SHA-256，所以校验过的就是落盘的；并发的 `put_end` 拿到同一个结果
- **磁盘**：完成但没被引用的 blob 全节点合计 ≤ 1 GiB，数据目录所在卷剩余空间不够 `size + 1 GiB` 时拒绝新上传
- **名字**：拒绝控制字符和双向控制符；扩展名和 mime 对不上时 daemon 补上正确的扩展名（`x.html` + `image/jpeg` → `x.html.jpg`）

**任意文件（2026-10 第二次修订）**：附件不再只限图片。原来「别的文件放进项目目录就行」在手机上做不到，scratch 会话也没有项目目录。

> **交付方式被 [ADR-44](#adr-44-非图片附件落到会话工作目录) 取代**：下面「agent 怎么收」（`capabilities.attachments` 里的 `*/*`、内置 adapter 声明「四种图片 + `*/*`」、adapter 在消息里列出文件在数据目录里的路径）、「否掉」里的「把文件复制进 workspace」和「代价」里关于数据目录路径与读文件审批的几条，已经改成：`capabilities.attachments` 只列 agent 原生收的 mime，其余附件由 daemon 复制到会话工作目录的 `.anycon/attachments/<session_id>/`，路径写在发给 agent 的文字里，adapter 收不到非原生的附件。这一节其余的——上传时的 mime 规则和存放扩展名、四种图片以外 daemon 不看内容、Web 里的文件条和只下载不渲染、`anycon send --file`、SDK 的 `uploadFile()`——保留，下面照原样留作历史。

- **上传**：`blob.put_begin` 收任意格式正确的 mime（`type/subtype`，RFC 6838 的字符，不带参数，≤ 127 字节，记成小写），不认识的类型用 `application/octet-stream`。四种图片照旧核对文件头、读宽高；其它类型 daemon 不看内容。大小、个数、配额、生命周期的规则不变（每个 ≤ `sessions.max_attachment_bytes`，每条消息 ≤ 20 个、≤ 20 MiB）
- **落盘**：`<blob_id>.<ext>`，图片的 `ext` 由 mime 定；其它文件取名字的扩展名（1–16 个 ASCII 字母数字，转小写），否则 `bin`。agent 和它的工具靠扩展名认类型（Claude Code 的 Read 读 PDF 就是）
- **agent 怎么收**：`capabilities.attachments` 里的 `*/*` 表示收任意文件；内置的三个 adapter 都是「四种图片 + `*/*`」。点名的图片照旧作为图片交给模型；其它文件**不读进请求**，adapter 在用户消息前面加一段文字，列出每个文件的名字、类型、大小和 daemon 上的绝对路径，agent 用自己的工具去读。Claude Code：在 `image` block 之后、用户文字之前加一个 `text` block；Codex：`turn/start.input` 的第一项文字
- **客户端**：图片照旧走规整（Web）；其它文件原样上传。Web 只把四种图片内联显示，其它附件显示成文件条，点了才下载，下载用 `application/octet-stream` 的 `Blob` 加 `<a download>`——`text/html`、`image/svg+xml` 之类的附件永远不会在 Web UI 的源里被渲染或执行。CLI 加 `anycon send --file`，SDK 加 `uploadFile()`

**原因**：路径交给 agent 而不是把内容塞进请求——PDF、表格、代码包各家模型的支持不一样，大文件塞进请求还会被会话历史一直带着重发（见上面的总量上限）；agent 本来就有读文件的工具，读多少由它决定。

**否掉**：

- Claude 的 `document` block（PDF / 纯文本直接进请求）：只有 Claude 有，Codex 没有对应的输入；进了历史的文档每个 turn 都重发，和图片一样撑大请求
- 把文件复制进 workspace：会弄脏用户的仓库（git status 里多出文件），scratch 会话也不一定有合适的位置
- daemon 按内容嗅探真实类型：只能认出一小部分格式，认不出的仍然要信客户端；不执行、不渲染的文件，类型只是给 agent 的提示

**代价 / 限制**：

- 文件在 daemon 的数据目录里，不在 workspace 里：Claude Code 读 workspace 之外的文件可能要走权限审批（Web 上会出现审批卡片）；Codex 的沙箱只限制写，读不需要审批
- agent 拿到的是本机路径：会话删除后文件随之删除，之后的 turn 里 agent 再去读同一个路径会找不到
- 一条消息 20 MiB 的合计上限原本是为图片定的，现在对文件也一样（文件并不进请求，这个上限对它们偏紧，先不区分）

---

## ADR-36 账号内接入：账号负责路由，daemon 负责开门

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：节点口令同时是「主人确认」：远程放宽配置要带它，而且只有在本机设的口令才算数。远程改 / 清除已有口令要带当前口令（第 5 条说「已配对设备上的 `node.set_enroll_password` 改」，现在指的是这个带 `current_password` 的形式）；口令接入的每次尝试同时计入主人确认的失败计数。下面「代价 / 限制」里的信任前提也适用于主人确认，「否掉」里的「口令只能在本机设置」仍然被否掉：节点还没有口令时远程可以第一次设置，只是设出来的口令不能做主人确认。

**背景**：公共 hub 的用处是随时随地换一台设备连上自己的节点。现在新设备只能走短码配对（ADR-29）：短码要从 daemon 本机或另一台已配对设备上拿，手边一台已配对设备都没有就进不去；公共 hub 上又只能手敲 16 位。

**决定**：

1. **两层，各自验证**。账号由 hub 验证，只决定「请求能不能送到这台 daemon 门口」；能不能成为这台 daemon 的设备，由 daemon 自己验证。账号登录本身不授予任何节点的访问权，任何一方单独失守都接入不了
2. **接入（enroll）**：登录了账号 A 的设备（A 的正式设备，或升级请求带 A 的 web 登录态的临时连接）对 A 名下的一台 daemon 发 `enroll_begin { node }`。hub 校验归属、在线、限速后分配 `enroll_id`，通知 daemon，之后像配对撮合一样只转发两者之间的 `handshake` 信封。握手的后半段就是现有配对：`Noise_XXpsk3` → `pair_confirm` → `pair_done` → `pair.ack`，落盘和钉公钥的规则一字不改，区别只在 PSK 从哪来：

   | 方法 | PSK 来源 | 需要什么 |
   |---|---|---|
   | `scan` 扫码批准 | 新设备生成 32 字节随机数 r，和节点 id、`enroll_id` 一起放进二维码；已配对设备在 Web UI 里扫码，经 E2E 把 r 交给 daemon。PSK = `HKDF-BLAKE2s(r, info = "anycon-enroll-scan-v1" ‖ node_id)` | 一台带摄像头的已配对设备 |
   | `code` 接入码 | daemon 生成 6 位数字一次性码，经 E2E 只交给批准的那台已配对设备；用户在新设备上输入，双方跑 CPace，输出作 PSK | 一台已配对设备 |
   | `password` 节点口令 | 用户给节点设的口令；双方跑 CPace（口令先经 Argon2id 加节点盐），输出作 PSK | 只要知道口令 |

   接入码有两个来源：批准一个 `code` 接入请求时生成（只对那个请求有效）；或者在已配对设备上「添加设备」时主动生成（5 分钟内本账号任一不请求批准的 `code` 接入都可以用）
3. **PAKE 用 CPace**（CFRG 选定的平衡 PAKE，ristretto255 + SHA-512 套件），放在 `crates/crypto`，和 Noise 一样一份实现编译成 Rust / wasm / Python wheel。CPace 的会话标识由双方各出 16 字节随机数（不用 hub 给的 `enroll_id`），信道标识绑定 `"anycon-enroll-v1"`、节点 id 和方法；输出直接当 XXpsk3 的 PSK，不新增握手模式
4. **在线猜测由 daemon 限**。hub 的限速只防滥用，不是安全边界——hub 本身可能就是攻击者：
   - `password`：从 daemon 发出自己的 CPace 份额起，没有以一条通过校验的 XXpsk3 第 3 条消息结束的，都算一次失败（错口令、超时、中途断开）。连续失败满 3 次后，每次失败要等 2^(n−3) 分钟才接受下一次（n 是连续失败次数）；连续 10 次停用口令接入，要在本机 `anycon passwd --enable` 或在已配对设备上重新启用。成功清零。计数在发出 CPace 份额之前先落盘（悲观计数，崩溃和中途断开也算失败）、重启不清零、全节点一个计数，不按来源分；同时只允许一个口令尝试，否则并发能绕过退避
   - `code`：一次性、5 分钟有效、每个码最多 3 次尝试；主动生成的接入码同时最多一个
   - `scan`：r 是 256 bit，不计数；请求 5 分钟有效
   - 每台 daemon 同时最多 3 个进行中的接入，多出来的直接拒绝

   CPace 保证每次在线交互至多验证一个猜测，hub 手里没有能离线穷举的东西。这是它和现有短码的根本区别：短码的 `match_id` 是短码的确定函数（ADR-29 的残余风险）
5. **节点口令**：默认没有。`anycon init` 结束时提示（daemon 起来后用 `anycon passwd` 设），Web 的 `/setup` 向导配对完成后也提示，都可跳过；之后用本机 `anycon passwd` 或已配对设备上的 `node.set_enroll_password` 改。至少 8 个字符，不做复杂度规则（在线猜测有硬上限，长度够就行）。daemon 只存 16 字节随机盐和 `Argon2id(口令, 盐, m = 64 MiB, t = 3, p = 1, out = 32)`，口令本身不存；客户端从不保存口令。设置、修改、清除、停用、重新启用、被锁定都通知所有已配对设备并进审计。节点口令不是账号密码，hub 不经手，ADR-22「公共 hub 没有密码」不受影响
6. **通知**：`code` 请求到达时，daemon 给所有在线的已配对设备发 `node.enroll_requested`，并发 `notify { category: enroll_requested }`（Web Push，不带 `session_id`，不带任何细节）。新设备经接入加入、口令连续失败满 3 次、口令接入被锁定、口令被改动，发 `node.security_event` 和 `notify { category: security }`。`notify.category` 新增这两个值
7. **请求里的设备信息只是提示**：PSK 生效之前，新设备自报的名称和平台没有经过认证（hub 能改）。批准界面写明「只批准你眼前这台设备」；认证过的 `ClientInfo` 仍以 XXpsk3 第 3 条为准。接入码只显示在批准的那台设备上，旁边提示「不要告诉任何人」。二维码内容不是 URL（`anycon-enroll:1:<node_id>:<enroll_id>:<r>`），只有 Web UI 内的扫码能读，不能被做成「点这个链接就批准」的钓鱼
8. **CLI**：`anycon connect <hub-url> --node <节点>` 先临时登录账号（邮箱验证码；`single` 模式也可以用 token），再选方法接入；拿到的登录态只放在内存里，用于那一次 WebSocket 升级，接入结束就 `/auth/logout`。接入完成后 CLI 和以前一样是持 device token 的设备，不常驻账号登录态。SDK 不做账号登录，仍用短码配对
9. **不变的**：短码配对保留，用于 daemon 的首次身份（daemon 还不属于任何账号，第一台设备只能在机器旁边配）、不登录账号的 CLI / SDK、以及二维码 / 链接。吊销不变，被吊销的设备可以重新配对或重新接入。hub 不持有任何密钥和秘密，只多一种撮合：按「账号 + 节点 id」，而不是按 `match_id`

**原因**：

- 账号登录直接放行，等于 hub（运营者、入侵者、数据库加邮箱一起泄露）能往任何账号里塞一台设备；邮箱或 GitHub 被盗等于电脑被远程控制。anycon 不做密码和二次验证，前提正是「账号权限很小」（architecture.md § 5.6），这个前提要保住
- 现有配对的缺口有两个：手边没有已配对设备就进不去；公共 hub 上要敲 16 位
- CPace 让低熵秘密（6 位码、人记得住的口令）在恶意 hub 面前也安全：只能在线猜，在线猜几次由 daemon 决定
- 复用 XXpsk3 和 `pair.ack`：握手、钉公钥、落盘的规则一行不改，三种方法只差 PSK 的来源
- `crates/crypto` 本来就是一份实现编译三端，ADR-29 当时「三端各实现一遍」的顾虑不成立

**否掉**：

- 账号登录即放行、由 hub 为设备公钥背书：见原因第一条
- 邮箱验证码直接当接入凭证：码由 hub 发出，hub 知道它
- 「两边各显示一个数字，让用户比对是否一致」（SAS）：hub 同时坐在两条握手中间，它的临时密钥是后选的，可以反复试，直到两边的 6 位数相同（约 2^20 次，秒级）。要防就得加承诺轮次，不如扫码或 PAKE
- 账号级密钥、恢复短语、跨设备密钥同步：architecture.md § 5.1 刻意不做；节点口令已经覆盖了「设备全丢了」的恢复
- 口令由 hub 验证（包括在 hub 上跑 OPAQUE）：hub 验证就等于 hub 开门
- daemon 上用 OPAQUE（增强型 PAKE）：它的好处是服务端被攻破时不直接泄露口令等价物，而这里的服务端是 daemon，daemon 被入侵本来就不在威胁模型内；CPace 更简单
- 口令只能在本机设置：已配对设备本来就有 agent 的全部权限，限制它不增加安全，只让人出门在外时没法补设口令

**代价 / 限制**：

- 节点口令是长期秘密。在公共 hub 的 Web UI 里输入时，hub 下发的 JS 能拿到它——和设备私钥同一个信任前提（ADR-32）。口令也挡不住钓鱼页面（passkey 方案才防钓鱼）。怀疑泄露就改口令；每次接入成功都有通知
- 拿到账号的人能把口令接入锁死、能用错的码把某个接入码试满 3 次（每次都得真的跑一轮 CPace），也能用接入请求反复推送骚扰你。影响的只是接入，已配对设备照常可用，而且每次都有通知
- hub 多看到一些元数据：谁在什么时候对哪台节点发起了接入、有没有完成。看不到接入码、口令、二维码里的密钥；方法本身在 `handshake` 体里，hub 不解析，但能从消息节奏推测
- CLI 只支持邮箱验证码和 token 两种账号登录；只配了 OAuth 的 hub 上，CLI 仍用短码配对
- Web UI 要加应用内扫码（摄像头权限 + 二维码解码）

**后续**（不在本条）：

- 同步 passkey 接入：从已配对设备把一个 passkey 的公钥登记到 daemon，新设备对 daemon 出的挑战签名（挑战绑定新设备的公钥），由 daemon 验签。防钓鱼、不用输入，等 passkey 登录做完再做
- 用接入码取代 `anycon pair --short` / `node.pair_begin { long: false }` 的 8 位短码，之后删掉 8 位短码。ADR-29 的残余风险只在 8 位短码上，到那时就没有了

**部分修订**：ADR-29（「否掉：PAKE」改为采用 CPace，用在账号内接入；短码配对本身不变）、architecture.md § 3.1（CLI 在接入时临时登录账号）、architecture.md § 5.1（设备全丢了也可以用节点口令接入）。

---

## ADR-37 Web Push、邮箱验证码登录和邮件通知

**背景**：v0.1 只有 token 登录，通知只在页面打开时出现（应用内 toast）。ADR-36 之后，「有设备请求接入」「口令被锁定」这类事件恰恰发生在用户不在已配对设备前的时候，没有推送就没有意义；新设备上登录账号也只能粘 token。这一条把 Web Push、邮箱验证码登录和邮件通知一起做掉（[spec/hub.md § 2.2 / § 2.3 / § 6](spec/hub.md#6-通知)、[spec/web.md § 4.1 / § 4.9 / § 7](spec/web.md#7-通知)）。

**决定**：

1. **SMTP**：`ANYCON_SMTP_URL` 配了才有邮件（验证码和通知走同一条通道），用 lettre。`smtp://` 是 STARTTLS（必须成功）、`smtps://` 是隐式 TLS；另有 `smtp+plain://` 不加密，**只允许本机和内网**：IP 字面量必须是回环 / 私有 / 链路本地地址；主机名（比如 compose 的服务名）在每次发信前由 hub 自己解析，所有地址都必须是本机 / 内网，然后直接连解析出的 IP（本机的 postfix、Mailpit 一类中继，以及测试）。用户名密码写在 URL 里（要百分号编码）。`ANYCON_EMAIL_FROM` 是发件人（`Anycon <noreply@example.com>` 或裸地址），配了 SMTP 就必填，否则启动报错。TLS 用内置的 webpki 根证书，不依赖镜像里的系统证书
2. **邮箱验证码登录（`single` 模式）**：只给**已经绑定了邮箱的账号**用。管理员和受邀用户先用 token / 邀请登录，在「账号设置」里绑定邮箱（发码 → 验证），之后在任何设备上都能用邮箱登录。`single` 模式不因为邮箱创建账号（加人仍然走邀请）；`multi` 的「邮箱即注册」随 `multi` 一起做
   - `POST /auth/email/send { email }` **总是** 200，邮箱没绑定就不发；邮件在后台任务里发，响应时间不随邮箱是否注册变化（防枚举）
   - 6 位数字码，10 分钟有效，每个码尝试 5 次作废；同一邮箱 60 秒内只发一次、每天最多 10 个码；每个邮箱每天累计验证失败 30 次后当天不再接受（换 IP 绕不过去，一天最多约 30 次猜测）；另按 IP 限速（发码 5 次 / 小时，验证 20 次 / 分钟）。失败的验证至少 250 ms 才回（响应时间不暴露邮箱是否绑定）。登录码每个邮箱最多同时 3 个有效（别人请求新码顶不掉你手里的）。库里只存码的哈希
   - 邮箱规范化：去首尾空白、整体小写；`accounts.email` 唯一
   - 绑定：`POST /api/me/email { email }` 发码（邮箱已被别的账号占用 → `409 email_taken`），`POST /api/me/email/verify { email, code }` 生效；`DELETE /api/me/email` 解绑（账号没有别的登录方式时 `409 last_login_method`）
3. **Web Push**：
   - VAPID 密钥对（P-256）首次启动生成，存 `${ANYCON_DATA_DIR}/vapid.json`（0600），公钥经 `/api/config.vapid_public_key` 下发（base64url，未压缩点）。JWT 的 `sub` 取 `ANYCON_VAPID_SUBJECT`，没设时 `ANYCON_PUBLIC_URL` 是 https 就用它，否则用 `mailto:` + 发件人地址
   - 订阅按**设备**存：浏览器把自己的 web 设备 id 和 `PushSubscription` 一起 `POST /api/push/subscriptions`，hub 校验这台设备属于当前账号、是 web、没吊销；同一设备只留一条（新的顶掉旧的）；吊销设备时删掉它的订阅
   - **推给谁**：daemon 本来就给每台已配对设备各发一封 `notify` 信封，所以 hub 只推给**这封信的收件设备**，并且只在它**没有在线连接**时推（在线时信封照常经 WebSocket 送到，页面在后台就由页面自己弹系统通知）。再叠加账号的通知偏好（§ 5）
   - 加密按 RFC 8291（`aes128gcm`），鉴权按 RFC 8292（VAPID，ES256）。载荷只有 `{ category, node, session }`——和 `notify` 信封外层一样的元数据，没有正文。`TTL` 1 小时（`enroll_requested` 5 分钟，和接入会话一样长），`permission_requested` / `enroll_requested` 用 `Urgency: high`。推送服务回 404 / 410 就删订阅
   - **只往已知的推送服务发**：订阅的 endpoint 必须是 https，主机落在内置白名单里（FCM、Mozilla、Apple、Microsoft 的推送域名），否则 `400 push_endpoint_not_allowed`。hub 是替用户发 HTTP 请求的一方，不能被当成访问任意地址（包括内网）的跳板
4. **邮件通知**：`permission_requested`、`error`、`enroll_requested`、`security` 四类可以发邮件。条件：配了 SMTP、账号绑定了邮箱、偏好里开了邮件、**账号此刻没有任何 web 设备在线**（用户正在看的时候不发；常驻的 SDK / CLI 设备不算）；同一账号同一类别 10 分钟最多一封（daemon 给每台设备各发一封 `notify`，这条去重同时把它们合成一封）。正文是固定模板（节点名 + 类别 + 链接），中英双语，不含任何会话内容
5. **通知偏好**：`notification_prefs(account_id, category, push, email)`，`GET` / `PUT /api/me/notifications`。默认：`permission_requested`、`error`、`enroll_requested`、`security` 推送和邮件都开，`turn_finished` 只开推送，`session_idle` 全关

**原因**：

- 推送要在用户「不在」的时候才有用；邮件是最后一道（手机没装 PWA、推送订阅过期）
- 只给绑定过的邮箱发码：`single` 模式是管理员自己的 hub，不该有「任何邮箱都能收码」的入口；绑定这一步也顺便证明了邮箱归属
- 推送只给收件设备、且只在它离线时：daemon 已经做了扇出，hub 再扇出一次就会重复；在线的设备已经有 WebSocket，再推一次就是同一件事响两遍，Chrome 还会因为「收到推送却不显示通知」降级
- endpoint 白名单：推送订阅是浏览器给的、用户可控的 URL，hub 每次 notify 都会去 POST 它，不设限就是 SSRF

**否掉**：

- 用第三方推送库（`web-push` 等）：要么拖 OpenSSL，要么 HTTP 客户端和我们不一致；RFC 8291 / 8292 用 RustCrypto 自己拼不到两百行，测试里对 RFC 8291 附录的向量
- 邮件走厂商 HTTP API：ADR-22 已否（只走 SMTP）
- 推送的 HTTP 客户端用 reqwest：reqwest 0.13 一旦打开任何 rustls 特性，同一个构建里所有 `reqwest::Client::new()`（cli / daemon 的测试在用）都会因为没装默认 crypto provider 而 panic。改用 hyper + hyper-util + hyper-rustls（`ring`，内置 webpki 根证书）
- 推送给账号下所有 web 设备：会重复（见原因）；没和这台 daemon 配对的浏览器点开通知也打不开节点
- 用户在线时也发邮件：太吵

**代价 / 限制**：

- 推送服务（Google、Mozilla、Apple）能看到「某个时刻有一条推送」和密文大小；载荷本身端到端加密，内容也只有类别和不透明 id
- iOS 只有加到主屏的 PWA 能收推送（Safari 的限制）
- 邮件通知不带正文，点开链接才能看到是什么；邮件服务商能看到节点名和类别
- 白名单之外的推送服务（自建的 autopush 之类）要改代码

**部分修订**：ADR-22（`single` 模式的邮箱登录只给已绑定的账号，不能用邮箱注册）。

---

## ADR-38 发布：原生 runner 上的矩阵构建，不用 cargo-dist

**已被 [ADR-95](#adr-95-hub-和-web-ui-单独编号单独发布) 部分修订**：第 3 条的镜像改由 `hub-v*` 标签触发 `release-hub.yml` 构建，镜像标签只有 `<版本>` 和 `latest`。

**背景**：v0.1.0 要发四样东西：hub 镜像、`anycon` 二进制（含安装脚本和 Homebrew formula）、两个 npm 包，每样都要带第三方许可证。[tech-stack.md](tech-stack.md) 原先计划二进制用 cargo-dist。依赖里有 aws-lc-sys 和 ring，C 代码要用目标平台的工具链编译。

**决定**（`.github/workflows/release.yml`，`packaging/`）：

1. 推 `v*` 标签触发。先全部构建、自检（镜像起得来、二进制 `--version`、npm tarball 装进空项目能加载 wasm），都通过之后才发布；手动触发只构建不发布，用来在打标签前试跑
2. **二进制**：一个手写的 GitHub Actions 矩阵。macOS arm64 原生构建，Intel 版在同一个 arm64 runner 上交叉编译（Apple 的 clang / ld 本身支持两种架构）；Linux x64 / arm64 各用原生 runner，在 Ubuntu 22.04 上构建，所以要求 glibc ≥ 2.35。产物是 `anycon-<target>.tar.gz` + `.sha256`，GitHub 的构建来源证明，安装脚本 `packaging/install.sh`（校验 sha256、装到 `~/.local/bin`、不用 sudo），formula 由 `packaging/homebrew-formula.sh` 生成，在 macOS 上从刚建好的 Release 装一遍、跑 `brew test` 再推到 `anycon-ai/homebrew-tap`
3. **镜像**：amd64 / arm64 各在原生 runner 上构建，按 digest 推送，再用 `docker buildx imagetools create` 合成多架构清单并打 `<版本>`、`<主>.<次>`、`latest` 标签（预发布版只打 `<版本>`）
4. **npm**：`bun pm pack` 打包（prepack 重新构建 dist 和 wasm；bun 把 `workspace:*` 换成实际版本），再用 `npm publish <tarball> --provenance` 发布，protocol 先于 sdk，已发布的版本跳过
5. **第三方许可证**：Rust 依赖用 cargo-about（`packaging/about.toml`，按发布的目标平台过滤，忽略 build / dev 依赖，离线运行只读 crate 源码包里的文件）；Web UI 里的 npm 包由 vite 构建时收集（`web/scripts/third-party-licenses.ts`），生成的清单随 Web UI 由 hub 下发。压缩包、镜像（`/usr/share/doc/anycon-hub/`）、`@anycon/protocol` 的 wasm 各带自己的那份

**原因**：

- cargo-dist 生成并接管自己的 release workflow，改动要用它的工具重新生成。我们的发布还有镜像、npm、许可证这几块，写进同一个 workflow 比把它们挂在生成的文件外面更直接；四个平台的矩阵本身不复杂
- 原生 runner 避开了交叉编译：不需要为 aws-lc-sys / ring 准备目标平台的 C 工具链和 cmake；镜像里的 Rust 构建在 QEMU 下要慢一个数量级
- 先构建后发布：GHCR、npm、Homebrew 任何一处先发出去而别处失败，都会留下一个不完整的版本；npm 的版本号发了就不能复用
- npm 发 bun 打好的 tarball：发布的就是自检过的那个文件；npm CLI 能附带 provenance，`bun publish`（1.4）没有这个选项

**否掉**：

- cargo-dist：见上
- QEMU 构建 arm64 镜像：太慢
- musl 静态二进制：能覆盖 Alpine 和老 glibc，但 aws-lc-sys 在 musl-gcc 下的构建没有验证过，daemon 在 musl 的默认分配器下的表现也没测过。先发 glibc 版，musl 放进 roadmap
- 用 `bun publish` 直接发：没有 provenance；在包目录里发布时还会再跑一遍 prepack，发出去的和自检的不是同一个 tarball

**代价 / 限制**：

- Linux 二进制要求 glibc ≥ 2.35（Ubuntu 22.04、Debian 12 及更新）；更老的发行版和 musl 从源码构建
- macOS 二进制没有开发者签名和公证：curl / Homebrew 下载不受 Gatekeeper 拦截，浏览器下载的要手动放行
- `ubuntu-22.04` runner 下线时要换成更老 glibc 的构建环境（比如容器），否则 glibc 下限会跟着升高
- 首次发布前要手动准备 GHCR 包的可见性、npm 包的 trusted publisher（`@anycon` scope 属于 npm 账号 `anycon`）、tap 仓库和它的 token（[CONTRIBUTING.md「发布」](../CONTRIBUTING.md#发布)）

**取代**：[tech-stack.md](tech-stack.md) 里「Rust 跨平台 release 用 cargo-dist」的计划。

---

## ADR-39 预览 dev server：Noise 隧道里的端口转发

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：`preview.allow_ports` 可以在已配对设备上加 / 删（`preview.set_port_allowed`，不需要节点口令；`preview.ports { include_blocked }` 列出现在不能预览的端口），不再要求在机器上写 `config.toml`；`preview.enabled` 从关到开要节点口令。端口策略本身（只转发回环、默认只放行会话的端口、本机 hub 的端口永远不行）不变。

**背景**：远程使用时，agent 在 daemon 机器上起了 dev server，用户在手机或另一台电脑上看不到。ADR-34 定下「不经 hub 反代 dev server：hub 会看到明文。预览本地服务只能做成 Noise 隧道里的端口转发，单独立项」，这一条就是那个立项。细节见 [protocol.md § 11](protocol.md#11-预览隧道)、[spec/hub.md § 13](spec/hub.md#13-预览)、[spec/daemon.md § 19](spec/daemon.md#19-预览)、[spec/web.md § 13](spec/web.md#13-预览)。

**决定**：

1. **hub 只转发密文**：预览流量是浏览器和 daemon 之间的 Noise 密文，hub 按信封路由，和会话流量同一条纪律。浏览器端用一个**独立的预览 origin** 加它自己的 service worker，把页面发出的请求塞进隧道
2. **预览 origin**：hub 配 `ANYCON_PREVIEW_URL`（如 `https://*.aiplace.app`），每个（节点, 端口）一个固定的随机 label（26 位小写 base32，由 daemon 生成），预览 origin 是 `https://<label>.aiplace.app`。预览域名必须和 hub 不在同一个可注册域名下（hub 启动时检查），本机开发和测试可以用 `http://*.preview.localhost:<端口>`。没配就没有这个功能。公共 hub 用 `aiplace.app`
3. **授权分两层**：
   - **daemon（安全边界，不信任 hub）**：已配对设备调 `preview.open { port }`，daemon 按端口策略检查后签发票据（票据 id + 32 字节密钥，默认 24 小时），记本地审计。预览页和 daemon 用 `Noise_NKpsk0` 握手：预览页没有静态密钥、钉住 daemon 的静态公钥，PSK 是票据密钥，prologue 绑定 label 和票据 id。`preview.close`、票据过期、吊销签发它的设备都会作废票据并断开隧道
   - **hub（防滥用）**：已配对设备拿设备 token 换一个预览令牌（`POST /api/preview/tokens`，hub 校验这台设备和节点有配对关系，并把 label 绑定到这个节点）。预览连接凭令牌认证，只能和这一台 daemon 互发 `handshake` / `data`
   - 票据和令牌都放在 URL fragment 里交给预览页（fragment 不发给 hub），存进预览 origin 的 IndexedDB。**预览 origin 不用 cookie**
4. **daemon 只转发到本机允许的端口**：目标只能是 `127.0.0.1` / `::1`；默认只允许会话自己起的服务（监听进程在会话 agent 的进程树或进程组里，或工作目录在会话的工作目录里），其他端口要写进 `preview.allow_ports`；`preview.enabled = false` 整个关掉
5. **独立的隧道协议**：预览不跑 JSON-RPC。每条传输消息是「累计回执 + 若干帧」，按 stream 多路复用 HTTP 请求和 WebSocket，每个 stream 单独流控。**回执是端到端的**：发送方收到对端的累计回执才释放保留的密文，在途窗口按往返时间周转，不受会话传输「保留 10 秒」的限制（[protocol.md § 3.1](protocol.md#31-消息大小)）
6. **浏览器端**：hub 在预览 origin 上只提供引导页、service worker、shim 和 WebSocket，这些文件和 Web UI 分开构建、分开嵌入，Web UI 的 origin 上取不到。service worker 拦截这个 origin 的全部请求；自己维护 cookie jar；做条件请求缓存；HTML 里注入 shim，让同 origin 的 WebSocket（HMR）也走隧道
7. **iframe 内嵌**：Web UI 的 CSP 加 `frame-src <预览域名>`；预览页只允许被 hub 的公网 origin 嵌入（`frame-ancestors`），iframe 带 sandbox、不给 `allow-top-navigation`。浏览器不允许时退回新标签页
8. **流量预算**：预览流量按账号单独计（`ANYCON_PREVIEW_BYTES_PER_MIN`、并发预览连接数上限），不占会话流量的每连接预算；超出时只暂停发往这条预览连接的信封（`rate_limited.to`），不影响会话

**原因**：

- dev server 返回的是源码和接口数据，等于会话内容。经 hub 明文反代会破坏「hub 只看到元数据」，公共 hub 还会变成能托管任意内容的服务
- **为什么要独立 origin**：dev app 是 agent 写的任意代码（加上它的 npm 依赖）。和 Web UI 同 origin，它就能读 IndexedDB 里的 Noise 私钥和会话缓存，等于交出所有已配对的节点。所以预览的引导代码也不能出现在 Web UI 的 origin 上：Web UI 的 service worker 预缓存了什么、hub 在主域名上提供了什么，都可能被诱导去注册一个隧道到攻击者节点的 service worker
- **为什么要独立的可注册域名**：同站的子域能往父域写 cookie（cookie tossing），覆盖 hub 的登录 cookie
- **为什么预览不用 cookie**：iframe 里的预览是第三方上下文，第三方 cookie 在 Safari 等浏览器里直接被拦；令牌放 IndexedDB（按顶层站点分区）在新标签页和 iframe 里都能用
- **为什么两层授权**：hub 不可信，票据必须由 daemon 签发、由 Noise 校验；但只有 daemon 一层的话，公共 hub 上谁都能用随便哪个 label 连上来当中转，hub 那层保证「只有拥有这台节点配对设备的人才能打开」
- **为什么默认只放行会话的端口**：已配对设备本来就能让 agent `curl localhost`，但那要经过审批；直接转发绕开了审批，所以默认收窄到会话自己起的服务
- **为什么端到端回执**：预览首屏（Vite 未打包模式）是几 MB 到几十 MB，会话传输的「保留 10 秒」把持续吞吐限在约 1.6 MiB/s。预览是新传输，可以从一开始就带回执，不用改 hub 协议

**否掉**：

- hub 明文反代：见原因
- 预览放在 hub 的 origin 或同站子域下：见原因
- 预览 origin 用 cookie 认证：iframe 内嵌时被拦
- 先做 CLI 的 `anycon forward`（类似 `ssh -L`）：浏览器预览（尤其手机）是主要场景；CLI 转发可以以后基于同一套隧道协议加
- WebRTC 直连：要在 daemon 里加 WebRTC 栈、ICE 和 TURN，单独做（[roadmap](roadmap.md)）。隧道协议和传输无关，以后换传输不改帧格式
- 在会话的 JSON-RPC 传输里跑预览：大流量会挡住会话事件，回执和流控语义也不同
- daemon 自己找一个可用的预览端口、或者预览任意本机端口：前者猜不准，后者见「为什么默认只放行会话的端口」

**代价 / 限制**：

- 预览页的引导页、service worker 和 shim 由 hub 下发，和 Web UI 同一个信任前提（ADR-32）
- 预览 origin 里的令牌和票据对 dev app 的 JS 可见。dev app 能拿到的就是这个端口在过期前的预览权；它本来就是跑在 daemon 机器上的代码
- dev app 里写死 `http://localhost:<端口>` 的绝对地址不工作；服务端设的 cookie 由 service worker 代管，`document.cookie` 经 shim 只能看到非 HttpOnly 的；dev app 自己的 service worker 不生效；硬刷新（绕过 service worker）会先回到引导页再自动重载
- 第一次打开要把整个首屏经 hub 传一遍；公共 hub 承担全部预览流量
- 浏览器在第三方 iframe 里不允许 service worker 时只能用新标签页

**部分修订**：ADR-34（「不经 hub 反代 dev server」：仍不反代明文，预览按本条做）、ADR-1 的修订说明里「经 hub 反代 dev server 仍然不做」同理。

**已被 [ADR-66](#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀) 部分修订**：第 2 条「预览域名必须和 hub 不在同一个可注册域名下」和否掉的「预览放在同站子域下」只对 `multi` 成立，`single` 允许同站；「覆盖 hub 的登录 cookie」这一条由 `__Host-` 前缀挡住。预览放在 hub 的 origin 上仍然不做。


---

## ADR-40 multi 模式：开放注册、管理员、配额、账号删除和 OAuth 绑定

**背景**：`multi` 是公共 hub 用的配置：开放注册，没有 bootstrap token。登录集合和身份模型已经在 ADR-22 / ADR-23 / ADR-37 定了；这一条记录实现 `multi` 时才定下来的取舍——谁是管理员、配额在哪里数、账号怎么删、OAuth 回调怎么挡 CSRF。行为细节见 [spec/hub.md § 2.2.1 / § 2.4 / § 2.6 / § 7.1](spec/hub.md)，总览见 [architecture.md § 3](architecture.md#3-运行模式)。

**决定**：

1. **未验证的 provider 邮箱从不使用**。provider 声明邮箱已验证才用它（GitHub：`/user/emails` 里 `primary && verified` 的那一条；Google：userinfo 的 `email_verified == true`），用途只有两个：匹配已有账号、作为新账号的邮箱。没有、未验证、读不到的邮箱（GitHub 的 `/user/emails` 返回 401 / 403 / 404 时照常登录，只是没有邮箱）一律不用来匹配，也不写进账号。想把这样的身份加到已有账号：先登录那个账号，在设置里关联（`link=1`，不碰账号的邮箱）。库里的 `identities` 只存 `(provider, subject, account_id, created_at_ms)`
2. **有效管理员读取时计算**。有效管理员 = `accounts.is_admin` 标记，或者（`multi` 且账号邮箱在 `ANYCON_ADMIN_EMAILS` 里）。授权和管理页只通过这一个函数判断；配置派生的管理员**不写回**库里的标记。管理页给每个账号标 `admin_by_config`，这种管理员不能经 API 取消（`409 admin_by_config`）；`single` 的 bootstrap 管理员（bootstrap token 登录的那个账号，账号 id 记在 `kv.bootstrap_admin_id`，不是「最早的管理员」：管理员标记可以授予别人，库在 `multi` 和 `single` 之间切换过之后，最早的管理员不一定是它；升级前的库在**升级后第一次启动时、不管哪种模式**就把当时最早的管理员钉住（`multi` 里管理员可能先被改掉，再切回 `single` 就晚了），新建时账号和记录在一个事务里写，记着的账号被删了就新建，被取消了管理员标记就补回来）不能被取消或删除（`409 bootstrap_admin`）；管理员不能对自己操作（`400 cannot_modify_self`，授予 / 取消 / 管理员删号都是；自己删号走 `DELETE /api/me`）
3. **配额按账号、在能原子执行的地方数**：
   - 设备数 / daemon 数：配对 / 接入收尾建设备记录时，「数 + 插」是 SQLite 一个写事务里的 `INSERT … WHERE 数量 < 上限`。一次配对建两台设备时整批在一个事务里，全成功或全失败
   - 在线连接数：永久连接认证、登记进注册表时，在注册表的同一把锁里检查。同一设备顶掉自己的旧连接不算新增；临时连接不受限，`pair_done` 原地升级也不检查（一台设备至多一条连接，设备数配额封住它）
   - 每日配对：严格滚动 24 小时的窗口，内存里计数，**每个成功的撮合恰好记一次**。`pair_begin`（账号已知）、`enroll_begin` 检查并记一次，撮合表记住这条登记已记账；`pair_join` 加入前先检查，撮合成立之前如果 host 的登记没记账（host 是第一次启动、没有账号的 daemon）才记在加入方的账号上，记失败回 `pair_failed { quota }` 而撮合还没建立，输错的短码什么都不记
   - 超限分别回 `pair_failed { quota }` / `enroll_failed { quota }` / `auth_fail { quota }`；用量经 `auth_ok.quota`、`quota_update`、`GET /api/quota` 暴露
   - 不限会话流量的字节数
4. **删账号**：
   - 不做单独的重新认证流程：要求当前浏览器会话创建于 10 分钟内，否则 `403 reauth_required`，用户退出再登录一次即可。判断看会话的**创建时间**，不看滑动续期后的过期时间
   - **物理删除**，一个事务：外键级联删设备、配对、token、会话、身份、订阅、偏好、预览记录和它创建的邀请；显式删它的审计行、它兑换过的邀请和以它的邮箱发出的登录码。只留一行 `account_deleted` 墓碑（账号 id、`by = self | admin`、时间，没有 IP 和 UA）
   - 先库后内存：事务提交之后才中止进行中的配对 / 接入、以 `4004` 关闭账号的所有连接（永久、带它 cookie 的临时、预览）
   - 自己删和管理员删是同一条路径；`single` 的 bootstrap 管理员删不掉
5. **OAuth 的 state 绑定浏览器，回调只回公网地址**：
   - `state` 是 32 字节随机数，库里只存哈希，10 分钟、单次使用、绑定 provider；PKCE（S256）的 verifier 存在 `oauth_states` 里，换 token 时取用。同时种 cookie `anycon_oauth=<state>`（`Path=/auth/callback`，`HttpOnly; SameSite=Lax`），回调时必须和 URL 里的 `state` 一致
   - 回调只回得到 `ANYCON_PUBLIC_URL`。`start` 收到的请求 `Host` 不是它时，302 到公网地址上的同一路径，**至多一次**（跳转地址的 query 末尾带 `hop=1`，带着它的请求不再跳；标记在处理请求前去掉，不进 state），目标只由配置的公网地址拼出
   - 回调的所有结果都是 302 加 `Cache-Control: no-store`，错误是 `oauth_error=<code>`，hub 内部出错也归为 `server_error` 的 302
   - 用户信息用 access token 调提供方的接口取，不解析 `id_token`（ADR-22）；access token 只在内存里用一两次；每次出站调用 10 秒超时、不跟随重定向、响应体有上限
6. **移除登录方式按账号串行，判断用锁里重读的账号**：解绑邮箱、解除 OAuth 身份、删登录 token（`single`）共用一把按账号的进程内锁；在锁里重新读账号、重新算账号的登录方式，再决定是不是「最后一种」，不够就 `409 last_login_method`。
7. **`single` 里 OAuth 也要邀请**：配了 GitHub / Google 不等于开放注册。新用户带着邀请码走 OAuth（邀请链接先落到登录页，页面上的按钮把码放进 `start?invite=`），hub 在建账号、绑身份的同一个事务里兑换邀请；没有邀请码 → `registration_closed`。身份或已验证邮箱能匹配上已有账号时照常登录，不消耗邀请

**原因**：

- 未验证邮箱：在 provider 那边给自己的账号挂一个别人的邮箱，成本是零；只要 hub 拿未验证的邮箱去匹配，就是冒领。ADR-22 原来的做法是未验证时插一步邮箱验证码再关联，但那要把「正在关联哪个身份」跨一次邮件往返保存下来，还要给一个用户随意填的邮箱发码。让用户先登录已有账号、再从设置里关联，不需要这个中间状态，关联也不再依赖邮箱
- 管理员读时计算：写回库里的话，把邮箱从 `ANYCON_ADMIN_EMAILS` 去掉之后权限还在，配置就不是管理员来源的唯一真相；读时计算让「改配置重启即生效」成立，也让 `admin_by_config` 能如实告诉管理员某个人为什么是管理员、为什么取消不掉
- 配额的检查点：「先数再插」分成两步，并发的两次收尾会一起读到「还有空位」。放进同一个写事务 / 同一把注册表的锁，才不会超。连接数在登记处数而不是在认证前数，同一设备的重连才不会和自己的旧连接抢名额
- 撮合成立时才补记、而不是每个 `pair_join` 都记：一次配对涉及两端，两边都记会让一次配对吃两个名额；`pair_join` 里的短码是用户手输的，输错（`not_found`）就烧一个名额，对用户是惩罚，对攻击者没用——在线猜测本来就受 IP 限速、短码一次性和 5 分钟有效期约束（ADR-29）。名额花在「发起」上，也正是 hub 内存里多出一个登记的那一步。但发起的一方没有账号时（第一次启动的 daemon 在临时连接上 `pair_begin`）那一步没有人可记；只检查不记的话，同一个账号可以一整天不停地吊销、配对新的 daemon 而不花一个名额。所以撮合表记住登记有没有记过账，没记过的，在撮合确定成立（所有校验都过了）的那一刻记在加入方的账号上：记失败时什么都还没改，登记原样留着，没有要撤销的东西；记成功之后撮合一定建立，也没有失败的路径。`pair_join` 加入前仍然先检查，名额用完的账号不能再去加入
- 滚动窗口而不是按日历日：按日历日清零，零点前后可以连用两倍的名额
- 10 分钟内登录过，而不是单独的重新认证：账号的登录方式有邮箱码、GitHub、Google、token，没有统一的「再输一次密码」；刚完成的登录本身就是刚证明过身份的凭据，复用它不用新增一套确认流程。看创建时间，因为会话是滑动续期的，一直开着的旧会话（或被偷走的）永远是「刚用过」
- 物理删除加墓碑：hub 本来只有元数据，保留已删账号的设备和审计行没有用处，只会留下可识别的个人信息（登录 IP 前缀、UA、邮箱）。墓碑让管理员看得到「有账号在什么时候被谁删了」，又不带可识别信息
- 兑换过的邀请也要删：`invites.used_by` 是 `SET NULL` 的外键，账号一删，这张邀请就变回「未使用」，没过期就能被再兑换一次。登录码按邮箱存、不带账号，不会级联，不显式删的话被删账号的邮箱在码有效期内还能拿码登录出一个新账号（`multi`）
- 先库后内存：先关连接再删库，中间的设备可以带着还有效的 token 重连，账号就删不干净；先删库，重连只会得到 `auth_fail { invalid }`
- `single` 保持邀请制：ADR-22 把登录方式和模式解耦，自建的人加一个 GitHub 登录，不应该因此让陌生人也能注册；注册是否开放只由模式决定。邀请的兑换和建账号放在一个事务里，邀请失败不会留下没有邀请的账号
- cookie 把回调绑在发起的浏览器上：只靠 `state`，攻击者可以自己发起一次授权，把带着攻击者 `state` 的回调地址交给受害者的浏览器（登录 CSRF / 授权码注入）；种在受害者浏览器里的 cookie 攻击者给不了。`SameSite=Lax` 够用，因为 provider 回来是顶层 GET 导航；`Path=/auth/callback` 让它不随其他请求发出
- 移除登录方式要串行：「检查还剩别的登录方式 → 删」是两步。只串行化其中一种（比如只串行身份解绑），另一种照旧能插进来：邮箱解绑和身份解除同时进行，各自看到对方还在，两条都成功，账号一种登录方式都不剩。判断还必须用锁里重读的账号：请求开始时取的账号快照里邮箱可能已经被另一个请求解绑；`single` 的 token 删除原来根本不检查，只有一个 token 的受邀账号能把自己锁在外面。bootstrap 管理员始终有 bootstrap token（它不是库里的行），不受影响。锁在进程内，hub 只跑单实例（[deploy.md § 1](deploy.md#1-边界)）
- 跳转至多一次：回调只回公网地址，从局域网 IP 或旧域名点登录的人得被送到公网地址上重走一遍；但反代改写了 `Host`（后端看到的永远不是公网域名）时，每次都会判定「不是公网地址」，不加限制会死循环。标记放在跳转的 URL 里（`hop=1`），不靠 cookie：跳之前还没有 state，也还没有种 cookie
- 回调出错也是 302：回调是浏览器的顶层导航，返回 JSON 错误页会把用户留在一个没有界面的白页上；Web UI 根据 `oauth_error` 在登录页或设置页里显示

**否掉**：

- 未验证邮箱先发验证码再关联：见原因
- 把 `ANYCON_ADMIN_EMAILS` 里的管理员写进库里的标记：见原因
- 每个 `pair_join` 都记每日配对（输错的短码也烧名额、同一次配对记两次）：见原因
- 先数后插、或在认证之前数连接：见原因
- 删账号时软删除（标记为已删除）、保留设备和审计行：hub 留着没有用处的个人信息
- 为删账号单独做重新认证端点（再发一个邮箱码、再走一次 OAuth）：登录方式有多种，每种都要写一遍；10 分钟内登录过已经够
- 用 `oauth2` crate 或 reqwest：授权码加 PKCE 只有几步；hub 已经有 hyper + hyper-rustls（Web Push 在用），再引一个 HTTP 客户端要重新处理 TLS 根证书和 rustls provider（ADR-37 里 reqwest 已经否过）
- 用请求的 `Host` 拼 `redirect_uri` 或跳转地址：Host 头投毒（ADR-23）
- 解析 Google 的 `id_token`：ADR-22 已否

**代价 / 限制**：

- 每日配对次数在内存里，hub 重启清零；hub 只跑单实例（[deploy.md § 1](deploy.md#1-边界)），不需要共享
- 管理员能看到全部账号的显示名和邮箱（元数据）；`multi` 里第一个管理员只能来自 `ANYCON_ADMIN_EMAILS`（或直接改库）
- 删账号不通知节点：节点上的会话历史和配对记录不动，节点要接入别的账号或 hub 得重新配对
- 只配了 OAuth 的 hub，CLI 的账号内接入用不了（CLI 只会邮箱验证码和 token），仍用短码配对（ADR-36）
- 用户在 provider 那边把邮箱改了，hub 不知道：身份按 `subject` 匹配，账号邮箱不会跟着变
- 管理页账号搜索只有 ASCII 字母不区分大小写（SQLite 的 `lower()` 只折叠 ASCII）：显示名里的非 ASCII 字符要大小写一致才命中。换来的是过滤和分页都在 SQL 里做，不把账号表读进内存

**部分修订**：ADR-22（OAuth 关联规则：未验证的邮箱先走邮箱验证码再关联）、ADR-37（`multi` 的「邮箱即注册」随这一条实现：发码给任何有效邮箱，验证通过时没有账号就建一个）。

---

## ADR-41 任务快照、提示和临时状态：三类新事件

**背景**：Claude Code 和 Codex 发出的很多消息，adapter 以前直接丢掉，协议的 `Event` 也表达不了：workflow 和后台任务的进度（`tool_call` / `tool_result` 描述的是一次调用，而这些调用早就返回了，任务还在跑；`/workflows` 在 `-p` 模式下不可用）、API 重试（用户看到的是 agent 像卡住了）、换模型 / 压缩上下文 / 配置警告 / MCP server 启动失败这类提示、`/context` `/cost` 这类本地命令的输出。`error { recoverable: true }` 的语义是「这个 turn 出了问题」，客户端按错误样式显示、可能带「重试」，不适合这些没出问题的提示。字段和语义见 [protocol.md § 6](protocol.md#6-会话事件)，daemon 的行为见 [spec/daemon.md § 8.3](spec/daemon.md#83-task--notice--activity)，界面见 [spec/web.md § 4.6](spec/web.md#46-会话页-nnodessession)。

**决定**：

1. **`task`：后台任务的状态快照，同一个 `id` 的后一条整条取代前一条**，不是增量。`kind`（`workflow` / `subagent` / `shell` / `other`）、`status`（`running` 和三个终态；终态只说明这一刻不在跑，Codex 的子 agent 收到新输入会从 `completed` 回到 `running`，客户端以最新一条为准）、`tool_id`（启动它的 `tool_call` 的 `id`，客户端据此把进度挂在工具块上）、用量、最近调用的工具、摘要；workflow 另带 `phases[]` 和 `agents[]`（每个 agent 的状态、token、最近调用的工具、错误、重试次数、是否来自缓存）
2. **daemon 节流 `task`**：按（会话，task id）前沿立即发，之后 1 秒窗口内的同状态快照合并、窗口结束发最新的一条（后沿）；`status` 变化（尤其进入终态）不受节流，立即发并作废挂着的后沿；内容和最近收到的一样的丢弃。daemon 记住每个任务的最新快照，agent 进程没了（`Exited`，以及 daemon 自己收进程的路径）时，还不是终态的任务各补一条 `cancelled`
3. **大小上限**：`agents` / `phases` 各 500 项（`agents` 先保住 `running` / `failed` 的），`title` / `label` / `last_tool` 200 字符，`summary` / `error` 4 KiB，`notice.message` 64 KiB（同 `tool_result.output` 的头尾截断）
4. **`notice`：非错误的提示**。`code`（开放集合，稳定取值见 protocol.md § 6）+ `level`（`info` / `warning`）+ `message`（agent 的原文）+ 少量专有字段（`model_from` / `model_to`、`resets_at_ms`）。客户端认识 `code` 时用自己的文案，不认识就按 `level` 显示 `message`。不触发推送通知
5. **`activity`：turn 进行中的临时状态**（`retrying` / `compacting` / `none`）。客户端显示成一条临时状态，收到任何内容事件、`turn_done` 或 `none` 时清掉
6. **`turn_done.usage` 加 `context_window` / `context_tokens`**：模型的上下文窗口，以及 turn 结束时窗口里已经占用的 token（最近一次模型请求的输入加缓存读写）
7. **`PermissionDetail.url`**：`kind = other` 的请求可以带一个要用户在浏览器里打开的链接（MCP server 的 URL 模式 elicitation）。只会是 `http` / `https`；Web UI 显示完整 URL 和一个「打开」按钮（`target="_blank" rel="noopener noreferrer"`），CLI 显示完整 URL，`--auto-approve` 不自动答复这类请求
8. 新增的字段全部可选（缺省不上线路），旧数据照常解析

**原因**：

- 快照整条取代，而不是增量：adapter 从 agent 那里拿到的就是任务的全量状态，增量要 daemon 和每个客户端各自重建，丢一条就错下去；整条取代让节流、漏发、历史分页（只关心某个 id 的最后一条）都是安全的。代价是体积，所以要节流和上限
- 节流放在 daemon，而不是 adapter 或客户端：事件流、SQLite、全文索引和历史分页（一页 192 KiB）的增长是 daemon 的成本；adapter 不知道有多少客户端在看；客户端节流省不掉存储。1 秒窗口和 `session.changed` 的节流一致
- 状态变化不节流、并作废后沿：终态必须及时到达；后沿定时器如果在终态之后才醒来，会用一条过期的 `running` 盖掉已经完成的任务（任务真的重新跑起来，是 adapter 报的新快照，不受这条影响）。窗口比较的是上一条**发出去的**状态，所以「running → failed」紧跟在一条 running 之后也立即发
- 定时器醒来要重新拿会话锁、检查会话和 agent 进程的代号：定时器在会话锁之外睡，期间会话可能被删、进程可能被换；不检查会把旧进程的快照发到新进程的事件流里
- 进程没了要补 `cancelled`：任务和 agent 进程同生死，只有 daemon 知道进程什么时候没了（崩溃的 adapter 没机会补）。不补的话界面永远显示「运行中」。daemon 被强杀时补不了，客户端在会话没有在跑、`background_tasks = 0` 时把非终态的任务显示成「已停止」
- `notice` 不复用可恢复的 `error`：两者对客户端的含义不同，前者不该画成红块、不该带「重试」、不该影响会话状态的判断。Codex 已有的 `agent_reconnecting` / `agent_context_reset` 保持原样，不在这一条的范围里
- `activity` 单独一类，而不是 `notice` 或 `status`：它要被后面的内容事件清掉，生命周期和提示不同；`status` 是会话级状态机，只有 daemon 能发
- `context_tokens` 单独给出：`input_tokens` 等是累计用量，回答不了「窗口还剩多少」
- `url` 只认 `http` / `https` 并显示完整地址：用户批准的是「我在这个地址上完成了」，看不全地址就没法判断；`javascript:` 之类的协议不能给打开入口。自动答复等于替用户声称做完了，所以 `--auto-approve` 不碰

**否掉**：

- 增量事件（`task_started` / `task_progress` / `task_done`）：见原因
- 在 adapter 里节流：adapter 不知道存储和客户端的情况，三个 adapter 要各写一遍
- 让客户端自己丢掉多余的快照：存储和传输的成本已经付了
- 复用 `tool_result.detail.background` 承载任务进度：它只能表达「还在后台跑」和最终结果，装不下阶段、各个 agent 的状态和用量
- `notice` 复用 `error { recoverable: true }`：见原因
- 把 `activity` 放进 `SessionSummary` / `session.changed`：它是 turn 内的瞬时状态，不需要列表页看到，也不该为它多发 `session.changed`

**代价 / 限制**：

- 节流合并掉窗口里的中间快照；观察者只保证看到每个状态变化和最新的进度
- 终态不是最终状态：Codex 的子 agent 可以从 `completed` 回到 `running`，所以客户端、daemon 和 adapter 都不能假设「进了终态就不会再变」（daemon 的节流、进程退出时的 `cancelled` 补发、客户端的后台任务计数都按最新一条快照的状态算）；Claude Code 的任务进入终态后 adapter 忽略后续的帧
- 一条 500 个 agent、每个带 4 KiB 错误的快照最坏约 2 MB，靠 1 秒节流、历史分页里「单个事件单独成页」和传输层分片兜住；超过 500 个 agent 的 workflow 在界面上显示不全
- `notice` 的 `code` 是开放集合，客户端要为不认识的 `code` 准备兜底显示
- 进程退出时补的 `cancelled` 快照里，`agents[]` 的状态保持原样（`running` 的 agent 仍写 `running`），客户端按任务的终态显示

---

## ADR-42 Windows：命名管道、Job Object、计划任务

**背景**：`anycon`（daemon + CLI）原先只支持 macOS 和 Linux，平台相关的地方都按 unix 写：本机通道是 Unix socket（ADR-27），agent 和它派生的进程按进程组清理（`killpg`），数据目录靠权限位 0700 / 0600，单实例锁是 `flock`，打开文件防「检查之后被换成符号链接」靠逐段 `openat`，daemon 的环境取自登录 shell（daemon.md § 5.5），预览的端口归属靠 `lsof` / `ps`，服务交给 launchd / systemd。hub 只发 Linux 镜像，不在这次范围里，但 CLI 的集成测试在进程内起 hub，所以它也要能在 Windows 上编译和测试。

**决定**（平台差异集中在 `crates/daemon/src/sys.rs`、`local.rs`、`fsopen.rs`，`crates/adapters/src/common/proctree.rs`，`crates/cli/src/service.rs`，`crates/windows-launcher`）：

1. **本机通道**：命名管道 `\\.\pipe\anycon-<数据目录规范路径（不区分大小写）的 sha256 前 8 字节>`，协议不变（每行一条 JSON-RPC）。管道的属主是当前用户，DACL 只允许当前用户，拒绝远程客户端；第一个实例带 `FILE_FLAG_FIRST_PIPE_INSTANCE`，名字已被占用时 daemon 起不来。管道名字是全局的，别的本机用户可以抢先建一个同名管道，所以客户端连上之后核对管道对象的属主 SID 是当前用户，不是就断开
2. **进程树**：每个子进程放进一个 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object，清理 = `TerminateJobObject`；最后一个句柄关闭时系统清掉 job 里剩下的进程，daemon 崩溃也不留孤儿。子进程带 `CREATE_NO_WINDOW`，有自己看不见的控制台、不和 daemon 共享（相当于 unix 上的独立进程组）。Windows 没有只发给一个进程的 SIGINT：优雅关闭是关 stdin → 等 → 终止整个 job；取消没有回应时的兜底是终止进程树（会话下次按 resume 接上）
3. **数据目录**：`~/.anycon`（`USERPROFILE` 下）在 `anycon init` 和 daemon 启动时设一份受保护的 DACL（当前用户、SYSTEM、Administrators，带继承），里面新建的文件继承它；`write_private` 写的文件另外显式设一次。单实例锁和 `config.toml.lock` 用标准库的文件锁（Windows 上是 `LockFileEx`）
4. **安全打开文件**：Windows 没有 `openat`。按完整路径打开，最后一段不跟随重解析点，然后对**句柄**复核：是符号链接 / junction 就算越界；`GetFinalPathNameByHandleW` 给的真实路径不在边界之内也算越界。目录用打开的句柄枚举（`GetFileInformationByHandleEx`）。路径一律用不带 `\\?\` 前缀的规范写法（`dunce`），交给 git、agent 和客户端的也是它
5. **环境**：不跑登录 shell，直接用进程环境（用户的环境变量在注册表里，进程启动时就拿到了）。变量名不区分大小写：环境表里的键统一大写，会话 env 的保护名单、黑名单、允许列表都按不区分大小写比较（否则 `path` 会绕过对 `PATH` 的保护）；保护名单加上 Windows 的 `USERPROFILE`、`APPDATA`、`SYSTEMROOT`、`TEMP` 等，黑名单加上 `COMSPEC`、`PATHEXT`、`PSMODULEPATH`
6. **关联目录的拒绝表**：Windows 的系统目录（按 `SystemRoot`、`ProgramFiles`、`ProgramData` 等定位）和 home 下的 `AppData`（自启动目录单列为更深的一项）、PowerShell 的配置目录、`scoop`；文件系统根是每个盘符的根和 UNC 共享的根；没有 `/var` 这类系统别名
7. **预览的端口探测**：直接调系统接口——监听 socket 和所属 pid（`GetExtendedTcpTable`）、进程表（Toolhelp）；「进程组」换成 agent 的 job（job 里的进程归属 agent 主进程）。拿不到别的进程的工作目录，按工作目录归属的规则不生效
8. **服务**：当前用户的计划任务 `anycon`：登录时启动、失败后每分钟重试、不限运行时长、用电池时照常运行，以登录用户的交互令牌运行，不需要管理员权限。任务拉起 `anyconw.exe`——一个 GUI 子系统的小启动器（没有控制台），它用 `CREATE_NO_WINDOW` 运行同目录的 `anycon.exe daemon`，并把它放进 `KILL_ON_JOB_CLOSE` 的 job（启动器被结束时 daemon 跟着结束）。计划任务设不了环境变量，非默认的数据目录用隐藏参数 `daemon --home` 传。`service stop` 先触发命名事件 `Local\anycon-stop-<hash>`（DACL 只允许当前用户）让 daemon 优雅退出，等不到再 `schtasks /End`
9. **发布**：`x86_64-pc-windows-msvc` 在原生 Windows runner 上构建，zip 里有 `anycon.exe` 和 `anyconw.exe`；安装脚本 `packaging/install.ps1`（校验 sha256、装到 `%LOCALAPPDATA%\Programs\anycon\bin`、加进用户 PATH、不要管理员权限）。CI 加一个 Windows job 跑 clippy 和全部测试；依赖 sh 脚本、伪终端或 unix 权限位的测试用 `cfg(unix)` 跳过

**原因**：

- 命名管道是 Windows 上本机 IPC 的惯用做法，tokio 直接支持；访问控制靠对象的 DACL，和「socket 权限就是认证」是同一个思路。AF_UNIX 在 Windows 10 1803 之后也有，但 tokio 不支持、权限也不按文件 ACL 走
- 属主核对：Unix socket 放在 0700 的数据目录里，别的用户碰不到那个路径；命名管道没有这层保护，`passwd` 之类的请求会把口令发给抢先建管道的人
- Job Object 是 Windows 上唯一能可靠清掉整棵进程树的办法（不会给孤儿换父进程，按父进程链找会漏），按句柄寻址也没有 pid 复用的问题；同一个 job 正好替代预览归属里的进程组
- 启动器单独一个二进制：Windows 上一个可执行文件要么是控制台程序要么是 GUI 程序，CLI 必须是控制台程序（否则 shell 不等它结束）。计划任务直接运行控制台程序会弹出一个窗口，关掉它 daemon 就停了；daemon 自己 `FreeConsole` 也会闪一下窗口，而且之后它起的每个控制台子进程都会各弹一个窗口。启动器让 daemon 从一开始就有一个看不见的控制台，它的子进程沿用这个控制台
- 计划任务而不是 Windows 服务：Windows 服务要管理员权限安装，以 SYSTEM 或存了密码的账号运行，拿不到用户的凭据（agent 要用）；注册表的 Run 键不能失败重启。`S4U`（「不管用户是否登录都运行」）同样拿不到用户的凭据
- 停止事件而不是控制台的 Ctrl+Break：daemon 的控制台是隐藏的，往别的进程的控制台发事件要先脱离自己的控制台再附加过去，CLI 自己的输出会受影响

**否掉**：

- Windows 上用本机 TCP 端口 + token：暴露面更大，要管 token（ADR-27 否掉过）
- AF_UNIX socket：见上
- Windows 服务（SCM）、注册表 Run 键、`S4U` 计划任务：见上
- `conhost.exe --headless` 拉起 daemon：没有文档，不同 Windows 版本行为不一定
- 让 `anycon.exe` 本身成为 GUI 子系统程序再 `AttachConsole`：交互命令（`passwd`、`attach`）在 shell 里没法用
- 读别的进程的 PEB 拿工作目录：要 `ReadProcessMemory` 和未公开的结构，不值得

**代价 / 限制**：

- `spawn` 和把子进程放进 job 之间有一个很短的窗口，子进程在这期间派生的进程不在 job 里（标准库不提供「挂起创建 → 放进 job → 恢复」）
- 预览的端口归属在 Windows 上只有进程树 / job 这一条；用户在终端里自己起的 dev server 要写进 `preview.allow_ports`
- 只发 x64；Windows on Arm 用 x64 版（系统自带的模拟）。最低 Windows 10 1809 / Server 2019
- 二进制没有 Authenticode 签名：浏览器下载会触发 SmartScreen 提示，`install.ps1` 下载的不受影响
- `schtasks` 的输出按系统语言本地化，`service status` 不解析它：「已注册」看退出码，「在跑」看本机通道连不连得上
- 测试：依赖 sh 脚本的假 CLI / 假 `gh` / 慢 git、伪终端和 unix 权限位的测试只在 unix 上跑，对应的 Windows 行为由各模块的 Windows 单元测试覆盖

---

## ADR-43 远程修改节点配置：白名单，安全相关的只能收紧

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：「只能收紧」改成「收紧自由，放宽要节点口令（主人确认）」；白名单扩大（`workspace.link_roots`、保留期、会话 env、`agents.<id>.enabled` / `dangerous_modes`、`sessions.history_retention`、`sessions.max_attachment_bytes`、`agents.probe_interval` 等，新增 `list` 种类和 `extended` 选择加入）；判断后端和预览端口有专门的远程方法。下面「决定」第 1 条的「只能收紧」清单和「刻意不在名单里」、「原因」里「远程能放宽的，只能是不扩大攻击面的设置」和「恢复要机器主人到场」、「否掉」里「放宽也允许，但要二次确认或口令」（口令现在正是这道确认）、「代价」里「不涉及放宽权限」，都以 ADR-75 为准；`agents.*.command` / `env`、`hub.url` / `hub.name`、`update.check`、`workspace.root` / `extra_roots`、`enroll.*` 仍然不在名单里。下文保留原样。

**已被 [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 部分修订**：`hub.group`（节点的分组名，只是给客户端看的标签）进白名单，可以任意改，并且热加载；`hub.url` 和 `hub.name` 仍然不在名单里。

**已被 [ADR-56](#adr-56-twin-可以使用别的节点daemon-作为受限设备配对范围由被使用的节点定) 部分修订**：`twin.enabled` 和 `twin.accept_links` 进白名单，和 `preview.enabled` 一样只能收紧。

**已被 [ADR-64](#adr-64-agent-启动超时按-agent-配置缺省-2-分钟) 部分修订**：白名单除了固定的键，还有按 agent 展开的键：配置里的每个 agent 一项 `agents.<id>.start_timeout`（ACP agent 是 `agents.acp.<id>.start_timeout`），可以任意改（带范围），热加载。`agents.*` 里的其余键（`command`、`env`、`enabled`、`default_*` 等）仍然不在名单里。

**背景**：节点设置的「限制」标签原来只读，要改并发数、超时、日志级别得登录到那台机器。但 `config.toml` 同时是机器主人的最后一道边界：`agents.<id>.command` / `env` 等于远程执行任意命令，`workspace.*`、`permissions.allow_session_env` / `session_env_allow`、`preview.allow_ports` 决定 agent 和预览能碰到机器上的什么，`permissions.allow_dangerous_modes` 决定 agent 能不能不经审批行动，`hub.*` 决定 daemon 连到哪。已配对的客户端可能被盗用（丢手机、公用电脑，浏览器里的设备私钥是明文放在 IndexedDB 的，[architecture.md § 5.6](architecture.md#56-威胁模型)）；如果它能改这些键，「放宽权限必须在机器上做」这道边界就没了。

**决定**：

1. **白名单，不是黑名单**。`node.get_config` 只返回、`node.set_config` 只接受下面这些键，其余一律不能远程改（`forbidden`），也不会出现在 `node.get_config` 里。只放热加载的键，改完不需要重启：
   - 任意改（带取值约束）：`sessions.max_concurrent`（1–32）、`sessions.idle_timeout`、`permissions.request_timeout`、`notify.turn_finished`、`notify.session_idle_after`、`log.level`、`worktree.default`、`worktree.branch_prefix`、`worktree.auto_archive_on_pr_close`、`preview.ticket_ttl`（5m–7d）
   - **只能收紧**：`permissions.allow_dangerous_modes`、`preview.enabled`，只能从 `true` 改成 `false`；远程想放宽回 `forbidden`（`data.reason = tighten_only`），要在机器上 `anycon config set`
   - 刻意不在名单里：`agents.*`、`workspace.*`、`permissions.allow_session_env` / `session_env_allow`、`preview.allow_ports`、`hub.*`、`enroll.*`（有专门的 RPC，各自有口令 / 批准的保护）、`sessions.max_attachment_bytes`、`sessions.history_retention`
2. **被 `ANYCON_*` 环境变量覆盖的键只读**。环境变量盖过文件，远程写进文件也不生效，所以 `node.get_config` 把它标成 `env_override = true`、`editable = no`，`node.set_config` 回 `forbidden`（`data.reason = env_override`）。`log.level` 还会被 `ANYCON_LOG` / `RUST_LOG` 接管，同样算
3. **整体校验，整体写入**。一次 `node.set_config` 里任何一项不合法（类型、范围、枚举、键重复）就回 `invalid`（`data.field` 是出错的键），一项都不写；校验通过后用 `anycon config set` 同一套写入逻辑（`toml_edit` 保留注释和格式、整份配置校验通过才原子替换、进程内锁 + `config.toml.lock`），再走同一条热加载路径（重读文件，各组件订阅配置变化），审计每个真正变化的键（`config.changed`：键、旧值、新值、发起设备）。和现在一样的值是空操作。并发的 `node.set_config` 在 daemon 里一次处理一个，所以旧值和「只能收紧」的判断不会基于过时的状态
4. **谁能调**：和其他 `node.*` 一致——任何已配对设备，没有设备分级；本机 socket 上也是同一套规则（CLI 不用这个 RPC，`anycon config get/set` 保持本地、不受白名单限制）
5. **`node.logs { lines?, level? }`**：只读现有的日志文件尾部，不另外收集；`lines` 缺省 200、最多 1000，每行最多 2 KiB。返回前去掉可能带会话内容的行，规则见 [daemon.md § 17](spec/daemon.md#17-诊断)

**原因**：

- 远程能放宽的，只能是不扩大攻击面的设置。并发数、超时、日志级别、通知策略、worktree 的默认选择和分支前缀改错了顶多是不方便，改回来就行；而放宽权限或改可执行的东西，一旦发生就是任意代码执行，被盗的客户端不该有这个能力
- 白名单的失败方向是安全的：以后加了新配置键，默认不能远程改，要加进名单必须经过评审；黑名单漏列一个就是漏洞
- 「只能收紧」让被盗的设备也能做一件有用的事（发现设备被盗时，别的设备可以立刻关掉危险模式和预览），却不能反过来
- 收紧的开关允许远程操作而放宽不允许，本质上是不对称的：恢复要机器主人到场。这正是想要的

**否掉**：

- 整份 `config.toml` 可远程编辑：等于远程命令执行，见背景
- 黑名单（只禁几个危险键）：见原因
- 放宽也允许，但要二次确认或口令：确认走的是同一条可能被盗的通道，没有新的信任根；口令（ADR-36）是接入新设备用的，不拿来给配置放行
- 远程改要重启才生效的键、远程重启 daemon：改错了可能让节点再也连不上，那时远程已经没法纠正
- 另起一条日志收集通道（推送到 hub 或第三方）：日志留在节点上，需要时由已配对设备经加密通道读取

**代价 / 限制**：

- 没有设备分级：任何已配对设备都能改名单里的键，比如把 `sessions.max_concurrent` 改成 1 让新会话排队，或把 `permissions.request_timeout` 设得很短让审批自动拒绝。这些都是可恢复的、进审计、不涉及放宽权限
- 取值范围（并发 1–32 等）只约束远程写入；机器上手写 `config.toml` 可以超出，`node.get_config` 照实显示，不会因此拒绝保存别的键
- `node.logs` 的过滤按 target 和 `error=` 字段做，是启发式的，不是内容识别；本机的 `anycon logs` 和日志文件本身不受它约束（见 daemon.md § 17 的残余风险）

---

## ADR-44 非图片附件落到会话工作目录

**背景**：ADR-35 只做图片，因为两个 adapter 都只认图片，别的文件要给 agent「放进项目目录就行」——这对手机和浏览器上的用户等于做不到。v0.2 要让任意文件都能当附件，而且对所有 agent（Claude Code、Codex、ACP agent）、所有文件类型一样地工作，不要求每个 adapter 各自实现一遍「文件怎么交给 agent」。ADR-35 的「任意文件（2026-10 第二次修订）」先做过一版——文件留在数据目录、adapter 声明 `*/*` 并在消息里列出路径；本条取代它的**交付方式**，上传和客户端部分沿用（见下面「和 ADR-35『任意文件』的关系」）。

**决定**（细节见 [protocol.md § 5.6](protocol.md#56-附件--blobadr-35)、[spec/daemon.md § 7.10](spec/daemon.md#710-附件adr-35)）：

1. **上传收任意 mime**：`blob.put_begin` 的 `mime` 去掉两端空白和 `;` 之后的参数，要求是 `type/subtype`（两段都是 RFC 6838 的 restricted-name：字母数字开头，之后是字母数字和 `!#$&-^_.+`，合计 ≤ 127 字节），转成小写记录；不合格的（空、没有 `/`、`*/*`、带别的杂质、太长）按 `application/octet-stream` 记录，**不报错**——mime 对非图片只是展示和给 agent 的提示，不值得让用户等了哈希和传输之后因为它失败。只有声明为 `image/png` `image/jpeg` `image/gif` `image/webp` 的才校验文件头、读宽高、按 mime 补扩展名。大小（≤ `sessions.max_attachment_bytes`）、每条消息 ≤ 20 个且合计 ≤ 20 MiB、配额、磁盘、名字（拒绝控制字符等）的规则不变。blob 仍存在 `blobs/<blob_id>.<ext>`，非图片的 `ext` 取自原文件名最后一个 `.` 之后的部分（1–16 个 ASCII 字母数字，转小写，否则 `bin`）
2. **能力**：`node.info.capabilities.file_attachments = true` 表示 daemon 能把任意文件交给任何会话；`node.info.attachment_limits { max_bytes, max_per_message, max_message_bytes }` 让客户端在算哈希和上传之前就拒绝超限的文件。agent 的 `capabilities.attachments` 含义不变：它能**原生**收的 mime
3. **原生还是落盘，开 turn / 插话时按当时的探测结果决定**：mime 在该会话 agent 的 `capabilities.attachments` 里 → 原生（`UserInput.attachments` / `attachment_paths`，和以前一样）；否则复制到 `<会话工作目录>/.anycon/attachments/<session_id>/<文件名>`，并在**交给 adapter 的文字**末尾追加一段英文清单（`[Attached files, saved in the working directory]`，每个文件一行 `- <相对工作目录的路径> (<mime>, <大小>)`）。事件流里的 `user_message` 仍是用户原文和附件元数据，不含这段文字。积压合并和插话同样处理（清单在合并后的文字末尾只出现一次）。adapter 只会收到它原生支持的附件，所以 claude / codex 里对非图片 mime 的 `Unsupported` 检查保留
4. **复制发生在送进 adapter 之前、目录复核之后**，不是 `session.send` 被接受的那一刻：worktree 会话的第一条消息被接受时 worktree 还没建出来；而关联目录 / worktree 的复核（ADR-33 第 5 条、ADR-34 第 9 条）就在开 turn 和插话前做，复制要落在复核过的目录里。代价是复制失败时用户消息已经在事件流里（见第 6 条）
5. **落盘的安全约束**：`.anycon`、`attachments`、`<session_id>` 每一级都必须是真目录，符号链接或文件一律拒绝——agent 能写工作目录（沙箱里的 agent 能在 cwd 里建符号链接，但写不到 cwd 之外），可以把任何一级换成链接，而 daemon 不在沙箱里，顺着链接写就是替 agent 越过它的写边界。**unix 上整个过程相对目录 fd 做，没有「先检查路径、再按路径打开」的两步**：从边界目录（项目目录；scratch 会话是工作目录自己）起逐级 `openat(O_DIRECTORY | O_NOFOLLOW)`——worktree 目录那几段也一样——缺的一级 `mkdirat` 之后再用 `O_NOFOLLOW` 打开一次，文件用 `openat(目录 fd, 名字, O_CREAT | O_EXCL | O_NOFOLLOW, 0600)` 建在拿到的 fd 里（`fsopen::open_dir_chain` / `create_new_file_at`，和 `fs.read` 同一套逐级 `openat`）。某一级在被打开之前被换成链接，`O_NOFOLLOW` 让它失败；拿到 fd 之后再换，文件落在 fd 指的那个目录里（那个目录哪怕被挪了位置、原路径换成了链接，也写不到链接指向的地方）。新建的 `attachments` 和 `<session_id>` 是 0700、文件 0600；重名加 ` (2)` 之类的后缀；文件名里的 `.` / `..`、Windows 不允许的字符和保留设备名换成安全的写法；同一个 blob 再次落盘（插话没送进去后重新排队、两条消息引用同一个 blob）沿用已有文件。工作目录在 git 仓库里（项目会话；scratch 目录不处理）时确保 `<git common dir>/info/exclude` 有排除 `.anycon/` 的一行（工作目录是仓库顶层就是 `/.anycon/`，是子目录就带相对仓库顶层的前缀）；写不进去就拒绝落盘，不留下没被排除的文件。复用 ADR-34 的 `ensure_real_dirs` / `info/exclude` 写入函数
6. **复制失败**（磁盘满、目录不可写、某一级是符号链接、没能写 exclude）：开新 turn 的消息，这个 turn 以 `error { code: "attachment_failed", recoverable: true }` + `turn_done { reason: error }` 收尾，会话进入 `error`，这一轮合并的消息都**没有**交给 agent，用户处理原因后重发（blob 已经绑定在会话里，重发可以带同样的引用）；插话失败照插话的规矩退回队列，下一个 turn 再试，不算 turn 失败。选这个而不是让 `session.send` 同步失败，是因为第 4 条
7. **清理**：`session.delete` 删 `<工作目录>/.anycon/attachments/<session_id>/`，只删这一个目录：unix 上同样从边界目录起逐级 `openat(O_NOFOLLOW)` 到 `attachments`（任何一级是符号链接就一个都不删），再相对目录 fd 递归 `unlinkat`，里面的符号链接只删链接本身，嵌套超过 64 层报错；scratch 会话随目录一起删，worktree 随 worktree 删（worktree 因有未提交改动被保留时，这个目录仍然删掉）。blob 本身的回收规则不变。已经落盘的文件不随归档、改名项目而动（路径相对工作目录）；worktree 在归档时被删掉又重建后，旧消息清单里的路径不再有效
8. **客户端**：Web 在节点有 `file_attachments` 时文件选择框不限类型，粘贴 / 拖入的任意文件都收（对每个 agent 都一样，包括一种附件都不原生收的）；agent 原生收图时图片照旧规整，agent 不收图时图片按普通文件原样上传；超过 `attachment_limits.max_bytes` 的文件在读之前就被拒绝；四种图片显示成缩略图，其它附件显示成文件条，点击用 `blob.get` 拉取后保存，文件名用 daemon 记录的名字，Blob 的类型固定是 `application/octet-stream`、用 `<a download>` 存盘——`text/html`、`image/svg+xml` 之类的附件永远不会在 Web UI 的源里被渲染或执行；导出 Markdown 写 `[file: 名字]`。节点没有 `file_attachments`（旧 daemon）时保持只收图片。CLI `anycon send` 加 `--file <path>`、`anycon new` 加 `--file <path>`（都可重复），SDK 有 `Node.uploadFile()`，`acceptsAttachment(node, agent, mime)` 看节点的 `file_attachments` 和 agent 原生收的类型

**原因**：

- 落到工作目录是对所有 agent 都成立的最小公约数：agent 本来就能读 cwd 里的文件（Claude Code、Codex、ACP agent 都有读文件的工具），不需要每个 adapter 实现一遍协议层的「文件」content block（各家支持的类型和大小限制都不同，ACP 还要看 agent 声明的 prompt 能力）
- 路径附在文字里而不是另开一个字段：adapter 接口不变，历史里 agent 的上下文就是它实际看到的文字
- 放在工作目录里而不是数据目录：agent 不能在数据目录里工作（ADR-34 的绝对拒绝）；读 cwd 之外的路径通常要走权限审批，放在 cwd 里不需要
- 复用 ADR-34 的 `.anycon/` 和 `info/exclude`：用户的仓库里不会出现新的未跟踪文件，也不会被 `git add -A` 提交

**和 ADR-35「任意文件」的关系**：那一节里交付方式的几条理由，逐条回答：

- **「把文件复制进 workspace 会弄脏用户的仓库」**：`/.anycon/` 写进 `<git common dir>/info/exclude`（ADR-34 为 worktree 就这么做，不改仓库里的 `.gitignore`），文件从来不会出现在 `git status` 里，也不会被 agent 的 `git add -A` 提交。工作目录是仓库的子目录时排除的是那个子目录里的 `.anycon/`。写不进 `info/exclude` 就拒绝落盘，不会留下没被排除的文件
- **「scratch 会话也不一定有合适的位置」**：scratch 会话的 cwd 就是它自己的 scratch 目录（workspace 根下的 `.scratch/<id>`），放在里面正合适；它不属于任何用户的仓库，不需要 `info/exclude`，会话删除时整个目录一起删
- **权衡**：文件留在数据目录时，agent 读 workspace 之外的路径要走权限审批（Claude Code 在 Web 上会弹出审批卡片，一个附件读一次问一次）；放进 cwd 避开了这一点。代价是每个落盘的文件在磁盘上有第二份副本（blob 一份、工作目录一份，各 ≤ `max_attachment_bytes`），daemon 要往 agent 能写的目录里写东西——所以才有第 5 条的 fd 相对打开
- **沿用**：上传时的 mime 规则（RFC 6838 的语法、不认识就 `application/octet-stream`）、存放扩展名、四种图片以外 daemon 不看内容、Web 的文件条和只下载不渲染、`anycon send --file`、`uploadFile()`、`[file]` 标题。**取代**：`capabilities.attachments` 里的 `*/*`（该字段又只表示原生收的 mime，协议里没有通配项了）、adapter 在消息里列路径、文件留在数据目录

**否掉**：

- 把文件内容塞进 prompt 文字：撞 `session.send` 的 1 MiB 上限，二进制不能表示，历史和全文索引里是大块数据
- 每个 adapter 各自实现「文件 content block」：agent 差异大、ACP 的能力是动态的；落盘方案不排斥以后某个 adapter 对特定类型原生支持（把它写进 `capabilities.attachments` 即可）
- 把 blob 文件的绝对路径（数据目录里）直接给 agent（ADR-35 第二次修订的做法）：数据目录不是 agent 的工作范围，读它要审批；每个 adapter 各自列一遍路径、各自声明 `*/*`，ACP 也得照做
- 软链接 / 硬链接 blob 到工作目录：硬链接让 agent 改到 blob 本身，符号链接指向数据目录（越界）
- `session.send` 被接受时同步复制：worktree 还没建出来、没有复核过的目录，失败要在建会话之前处理
- 保留 `unsupported`（agent 不收就拒绝）：这正是要消除的限制

**威胁模型**：配对设备上传的文件由 daemon 写进工作目录，**没有扩大攻击面**：已配对设备本来就能让 agent 在这个目录里写任何文件（权限就是 agent 的权限，只受审批和 workspace 边界约束，[architecture.md § 5.6](architecture.md#56-威胁模型)），而 daemon 写的范围更小——只有 `.anycon/attachments/<session_id>/` 一个目录，每一级拒绝符号链接，单个 ≤ `max_attachment_bytes`、一条消息 ≤ 20 MiB。agent 可能因此读到用户传的任何文件，这是传附件的本意。**这一条能成立靠第 5 条的 fd 相对打开**：如果只在按路径写之前 `lstat` 检查，agent 在检查和创建之间把一级换成链接，daemon 就会替它把文件写到沙箱外面——内容和名字虽然是用户给的、也不覆盖已有文件，但那是一个越过沙箱写边界的原语。**Windows 上没有对应物**（没有相对目录句柄创建文件的有文档的办法），落盘仍是逐级 `lstat` 之后按路径 `create_new`，删除是逐级 `lstat` 之后 `remove_dir_all`，检查和操作之间有一个很短的窗口：agent 恰好在这一刻把某一级换成指向别处的链接，文件会建到链接的目标里（不覆盖已有文件）、删除会删到目标里同名的 `<session_id>` 目录。这是已知的残余，和 ADR-33 / ADR-34 里其它按路径做的复核一样是纵深防御，不是隔离。hub 看到的仍然只是密文 `data` 信封（元数据不变），不改 `architecture.md § 5.6`、README 的隐私模型和 `SECURITY.md` 的表述。daemon 不解析、不执行文件内容；Web 里的文件条只在用户点击时下载，不渲染非图片内容（`image/svg+xml` 也是文件条，不当 `<img>` 显示），下载走 `application/octet-stream` 的 Blob

**代价 / 限制**：

- 每个会话至多这些文件占着工作目录的磁盘，直到会话删除；归档不清理
- 复制发生在 turn 开始时，所以复制失败体现为这个 turn 失败，而不是 `session.send` 的错误；用户消息已在历史里但这一轮没有交给 agent
- 清单里的 mime 是客户端声明的（只有四种图片被校验），只供 agent 参考
- 单个文件仍受 `sessions.max_attachment_bytes`（默认 10 MiB）限制；大文件要先放进项目目录
- Windows 上落盘和删除没有 fd 相对的实现，见「威胁模型」里的残余窗口
- 工作目录里的副本被 agent 改过、删过，daemon 不知道也不管（同一个 blob 再次落盘时若文件不见了或大小不符会重新复制）

---

## ADR-45 多个 workspace 根

**背景**：workspace 只有一个根（ADR-9）。项目分散在几块盘上（内置盘放不下、外接盘或数据盘上有一整个 `projects/`）时，只有两条路：在根里放符号链接（指向根外的符号链接按 ADR-9 的路径安全规则是被拒绝的），或者逐个关联（ADR-33，每个目录都要在客户端点一次，之后新建的目录也不会自动出现）。

**决定**：

- **配置**：`workspace.root` 是**主根**（放 `.scratch/`，新项目缺省建在这里，行为和 v0.1 一样）；新增 `workspace.extra_roots = []`（绝对路径或 `~` 开头，也可以用 `ANYCON_WORKSPACE__EXTRA_ROOTS` 设）。每个根下的一级子文件夹都是项目，不需要注册。**启动时读一次，不热加载**；`anycon config set` 改了之后提示要重启，并且马上按启动时的规则判一遍、把问题打印出来
- **名字全局唯一**：所有根下的项目和关联项目共用一个命名空间，`fs.*` 的 `<项目名>/<相对路径>`、会话的 `project`、`session.list { project }` 都不变，客户端不需要知道项目在哪个根。同名时优先级 **关联项目 > 主根 > 额外根（按配置顺序）**，输的那个不出现在列表里，每个名字每次进程 warn 一次（沿用 ADR-33 的做法）；新建、克隆、改名、恢复、scratch 转项目、关联遇到任何一个根里已有的同名条目都返回 `exists`。名字按 NFC 规范化后比较，任何一个可用根所在的卷不区分大小写（APFS 默认）时，整个命名空间都按不区分大小写比较
- **启动时的校验**，分两类：
  - **配置错误，daemon 拒绝启动**（错误里写明哪一项、为什么）：额外根和别的根（含主根）相同或嵌套；额外根在 anycon 数据目录里（含等于）或包含数据目录；额外根是文件系统根。「相同 / 嵌套 / 包含」按目录身份 `(dev, ino)` 沿祖先链判断，同一个目录的另一种写法（符号链接、`..`、大小写变体）绕不过去（参照 ADR-33 的绝对拒绝）；不存在的根只能按路径前缀比较
  - **暂时用不了，跳过并 warn**：额外根不存在或不是目录（外接盘没插）、`~` 展开不了。daemon 照常启动，这个根不扫描、不监听、不能新建；`node.info` 里它 `available = false`；`anycon doctor` 里对应的一项失败并提示挂上之后重启
  - 主根沿用 v0.1：`Workspace` 启动时创建它，不套数据目录 / 文件系统根的检查（升级之后原来能起来的配置照样起得来），只参与「和额外根不能重叠」
  - **没有套 ADR-33 的内置拒绝表**（`~/.ssh`、`/etc`、`/var`、`/opt`…）：那张表是启发式的，靠 `link_roots` 里显式列出来放行；额外根是运维自己写在配置里的，没有对应的「显式放行」，套上去会把 `/opt/work`、`/var/projects` 这类正常位置挡掉（macOS 的临时目录 `/var/folders/…` 也在表里）。绝对拒绝里和额外根有关的三条（文件系统根、数据目录、根之间重叠）都检查了
- **关联目录的规则对所有根生效**（ADR-33 的绝对拒绝）：任何一个 workspace 根里面（`invalid`）或包含它们的目录都不能关联；这次启动时不可用的额外根也算（只剩路径前缀可比，它之后被挂上时，落在里面的关联项目复核会当作不再允许）
- **协议**：`Project.root`（文件夹项目所在的根，关联项目没有）；`NodeInfo.workspace_roots`（`{ path, primary, available }`，主根在最前，额外根按配置顺序；`workspace_root` 仍是主根）；`workspace.create` / `workspace.clone` 的可选 `root`：必须是 `workspace_roots` 里某一项的 `path`（`~` 展开、`..` 和符号链接按 canonical 路径认；根下面的子目录不算），缺省主根，不在列表里 → `invalid`，在列表里但不可用 → `not_found`；`TrashEntry.root`。全部可选字段，老客户端和老 daemon 互相照常工作（客户端缺省按主根）
- **回收站按根**：每个根有自己的 `.trash/<名字>-<时间戳>/`（`rename` 不跨文件系统，大目录也不用拷贝）。`workspace.trash_list` 汇总所有可用根并标出来自哪个根；`restore` 回到原来的根（回收站在哪个根就还原到哪个根，名字被任何一个根占着都是 `exists`）；`purge` 和 `trash_retention_days` 的自动清理覆盖所有根。回收站 id 在所有根之间唯一（`trash` 撞上别的根里同一秒的同名条目时返回 `exists`，让客户端稍后重试），所以 `restore` / `purge` 仍然只带 id
- **scratch 只在主根**：`.scratch/<session-id>/` 和转成项目（`session.promote` → 主根）都在主根里，同一个文件系统
- **改名只在同一个根内**：新名字落在项目原来所在的根里（跨根要拷贝，不是改名）；重名检查是全局的
- **fs watch 覆盖每个可用的根**：只 watch 每个根的一层，防抖 500 ms。同名项目换了落脚的目录（主根里的同名文件夹没了、露出额外根里的）发 `workspace.changed { updated }`，识别改名按 `(dev, ino)`（不同根可能在不同的盘上，光比 inode 会把别的盘上碰巧同号的目录当成改名）
- **会话的位置**：仍然是 `folder:<名字>#<dev>:<ino>`，不记是哪个根（根被整体搬走、或者配置里换了顺序，会话照常能用）。「设备号不同 = 整个根搬到了别的盘，接受并重新记下」这条加了一个条件：记下的设备号如果现在还是某个根所在的盘，说明名字现在指向了另一个根里的另一个目录（比如原来那个进了回收站，别的盘上的根里建了同名的），拒绝续接
- **Web**：节点有多个根时，新建项目（空项目 / 克隆）对话框多一个「位置」下拉，默认主根，不可用的根灰掉；选了主根（或没动）时线路上不带 `root`。已有目录的方式不受影响。节点设置的 Workspace 标签列出所有根和状态，回收站条目标出来自哪个根。项目列表不显示根，项目页本来就显示完整路径
- **CLI**：`anycon projects create` / `clone` 加 `--root <path>`（本机 daemon 时相对路径按 CLI 当前目录解析）；`anycon projects` 的 LOCATION 列给不在主根里的项目标 `root: <路径>`；`anycon doctor` 每个根一项（主根 `workspace`，额外根 `workspace:<路径>`），配置错误另有一项 `workspace_roots`

**原因**：

- 根是「这台机器上哪些父目录归 anycon 管」，运维决定，和 `link_roots` 一样是配置，不是客户端能改的东西。一个根下的所有项目自动出现、在手机上新建 / 克隆时可以选放在哪块盘，这是关联给不了的
- 名字全局唯一是为了不动协议：项目名在 `fs.*`、会话、worktree 记录、CLI 的 `--project` 里到处是唯一键，改成「根 + 名字」要动所有这些，也要迁移已有数据
- 每个根一个 `.trash`：全局一个回收站要跨文件系统搬目录，`rename` 退化成拷贝再删除，既慢（`node_modules`）又不原子
- 配置错误和暂时用不了分开：嵌套 / 重叠不会因为插拔一块盘改变，放着不管会出现同一个目录既是根又是另一个根里的项目，早点拒绝；外接盘没插是常态，不该让 daemon 整个起不来（agent、会话、别的根都还能用）

**否掉**：

- 每个根一个命名空间（项目名可以重复，路径写 `<根>/<项目>`）：见上，要动协议、存储和所有客户端
- 额外根热加载：要重建 watcher、`.trash`、命名空间，根的集合变了之后会话的位置和回收站归属都要重新判断；重启的代价小得多。远程改配置（`node.set_config`）是单独的功能
- 客户端增删根：见上
- 对额外根套内置拒绝表：见上
- 主根也套数据目录 / 文件系统根的检查：会让升级后原来能起来的配置起不来

**限制**：

- 外接盘在 daemon 启动之后才挂上：这个根要重启才生效（doctor 会提示）；启动时可用、之后拔掉的根，`available` 会变成 false，里面的项目从列表里消失，会话下次拉起时 `not_found`
- 同名时输的那个根里的文件夹还在盘上，只是列表里看不到、会话也解析不到它；要用它，改名或挪走赢的那个
- `fs.list ""` 列的是主根（含它的 `.trash` / `.scratch`）；额外根的 `.trash` 不能经 `fs.*` 读
- 主根里新建的项目、scratch 转的项目永远在主根；想放进额外根，在 `workspace.create` / `clone` 里指定 `root`，或者在盘上自己建文件夹

**已被 [ADR-86](#adr-86-外接盘掉线根可以中途不可用daemon-不被它拖住) 部分修订**：根的可用性改成运行时状态，暂时用不了的根（含启动之后才不可用的）在盘挂上之后自动接上，不用重启；主根建不出来时 daemon 降级启动，不再退出；主根不可用时新建的临时会话放在数据目录旁边的备用目录里。根的集合仍然只在启动时读。

---

## ADR-46 导出 / 导入：一个 zip、只走本机通道、导入不带 agent 会话 id

**决定**：`anycon export` 把会话历史（含附件）写成一个 zip（`manifest.json`、每个会话一个 `session.json` + `events.jsonl` + 附件文件，格式见 [daemon.md § 20](spec/daemon.md#20-导出文件格式anycon-export--import)），`anycon import` 读它。

1. **只走本机 socket**（`local.export` / `local.import`，ADR-27）：daemon 拥有数据库，由它读写，不会和正在跑的会话并发写；路径是 daemon 所在机器上的，远程客户端不该能让 daemon 读写任意文件，经 hub 一律 `forbidden`。进度只发给发起的连接。
2. **zip，每个会话一个目录**：用户能用任何 zip 工具看里面有什么；事件用 JSONL（和 `session.history` 同结构）；附件原样放文件。manifest 写 `format` / `version`，格式有版本，读的一方不认识就拒绝。
3. **导入把压缩包当不可信输入**：只认格式定义的条目名，拒绝符号链接、超限的大小、版本不认识的、SHA-256 对不上的；`session.json` 的每个字段都校验（项目名、worktree 路径和分支名之后会拼进路径和 `git` 命令）。压缩包层的问题整个拒绝；会话层的问题只让那个会话失败，每个会话一个事务，不留半个会话。
4. **已存在的会话跳过，不覆盖**：导入不是合并，重复导入同一个文件是无操作。
5. **`agent_session_id` 导出但导入时清空，`launch_args` 不导出**：agent 的会话文件在别的机器上不存在，带着 id 的话下一次发消息 resume 必然失败，而且 id 一直在，会一直失败。清空之后下一次发消息开一个新的 agent 会话，历史仍在、仍可搜索，只是 agent 不记得。`project_loc`（目录身份）同样是原机器的东西，导入时为空，第一次拉起时按本机同名项目补记。
6. **导入的会话没有进程**：导出时在跑的变成 `interrupted`，没有答复的权限请求在历史里收尾，worktree 记录标成目录不存在（`missing`，下一条消息按分支重建；已经是 `removed` / `failed` 的不变）。
7. **默认包含已归档的会话**：导出是唯一的备份手段，缺省就得是完整的。`--exclude-archived` 才排除（`skipped_archived` 记个数）；点名的会话不受它限制。不采用 `anycon ls` 的惯例（默认排除、`--all` 才含）：备份默默少一部分数据，比多带一点数据糟糕得多。

**原因**：会话历史只在 daemon（ADR-5），这是用户唯一的备份 / 搬迁手段，而复制数据目录只能原样恢复到同一个节点身份——它连密钥一起带走，搬到新机器等于克隆节点。导出只带会话历史，不带密钥、配对设备、配置、审计，所以文件泄露的后果是内容泄露（明文，所以 0600、要妥善保管），而不是节点被冒充。

**否掉**：

- 导入时保留 `agent_session_id`，resume 失败再自动退成新会话：改动 resume 的失败处理（今天它让这一轮失败并保留 id），而且同一台机器上「恢复数据库、保留 `~/.claude`」本来就少见；留一个以后可以加的开关，比默认就让每次发消息报错好。
- 经 hub 远程导出 / 导入：要在 hub 上走几个 GiB 的密文，还要在协议里加方法；备份是在 daemon 所在机器上的事。
- 导入时覆盖或合并已有会话：合并两份事件流没有可靠的规则（seq 冲突、重复消息）。
- 把整个 SQLite 文件放进压缩包：带上密钥和配对设备，也无法跨版本迁移和校验。
- 用广播的 `job.progress` 报进度：它发给所有在线客户端（含经 hub 的），`job.done` 也没有地方放导入报告。

**代价 / 限制**：导入一个会话期间事务持着数据库写锁（事件分批写，见 daemon.md § 20.7）；同一台机器上恢复时 agent 不接着原来的对话；压缩包没有加密和签名；在旧版本 daemon 上导入含新事件类型的导出会让那个会话失败。

---

## ADR-47 ACP adapter：每个 agent 一个 adapter，一个进程服务它的所有会话

**背景**：ADR-26 / ADR-25 之后，OpenCode、Gemini CLI、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi 这类 agent 都说 [ACP](https://agentclientprotocol.com)（stdio JSON-RPC）。路线图要的是「一个 adapter 一次覆盖」，而 ADR-24 要求客户端不内置任何 agent 知识。

**决定**（实现在 `crates/adapters/src/acp/`，细节和映射表见它的 README，规格见 [spec/daemon.md](spec/daemon.md) § 5.7 / § 7.3）：

1. **一个实现，每个 agent 一个 adapter 实例**：同一份 ACP client 代码，但 `agent.list` 里每个 agent 是独立的一项，id 是它的名字，配置在 `[agents.acp.<name>]`（`enabled` / `command` / `env` / `dangerous_modes` / `default_*` 和别的 agent 一样）。内置注册表八项（命令和包名取自官方注册表）；用户可以覆盖命令，也可以加注册表里没有的（必须写 `command`）。daemon 的 adapter 集合随配置热增减，不用重启（`Adapter::id` / `label` 因此从 `&'static str` 改成 `&str`）。
2. **一个 agent 一个进程，服务它的所有会话**（ACP 的设计就是一条连接多个会话），进程按挂着的句柄数计数，最后一个会话脱离才退出。daemon 的 `idle_timeout` 只是让一个会话脱离（agent 有 `session/close` 就关掉它）。agent 声明 `session/resume` 或 `session/load` 时 `capabilities.resume = true`，daemon 才回收会话，下次 `send` 续接；两者都没有的 agent，daemon 不回收它的会话。续接不上（会话不在了）就开新会话并发一条可恢复的 `agent_context_reset`，和 Codex 一致。
3. **安装 = 命令的第一个词在 daemon 环境的 `PATH`（和已知安装目录）里**；不跑 `npx` / `uvx`。注册表里的 agent 没装、用户也没动过它的配置段时**不出现在 `agent.list` / `doctor` 里**（claude-code / codex 没装要显示「未安装」是引导安装，八个用户可能一个都不用的 agent 一直挂着「未安装」只是噪音）；装了自动出现，动过配置的照常列出。
4. **client 能力**：不声明 `fs` 和 `terminal`（agent 用它自己的工具，权限走 `session/request_permission`；声明了就等于让 daemon 代 agent 读写文件、跑命令，违背「daemon 不做终端、文件编辑」，daemon.md § 1）；声明 `elicitation`（form / url，规格 § 9.1 把 agent 的结构化提问接进权限通道）和 `session.configOptions.boolean`（不声明 agent 不给布尔选项）；不声明 `auth.terminal`、`session.notices`、`session.compaction`（没有交互式终端；规格里 ACP 不产生 notice / activity 事件）。
5. **不调 `authenticate`**：登录方式可能要打开浏览器或读终端输入，daemon 做不了。`session/new` 报 `-32000` → `not_authenticated`，hint 列出登录方式，`terminal` 类型的给出要在机器上跑的命令。
6. **只用 v1 稳定接口**，依据官方 `schema/v1/schema.json`（入库在 `crates/adapters/tests/fixtures/acp/`，测试用它校验 adapter 发的每条消息）。模型 / 思考等级 / 模式 / 其余选项全部来自 `configOptions`（没有 `category = model` 的选项就不提供模型选择；不支持旧的 `models` 字段和 `session/set_model`，它们不在 v1 的 schema 里）；`PromptResponse.usage`（单 turn 还是累计没定）不读，所以没有 token 数，只有上下文占用和 USD 费用的增量。
7. **设置只发变化的**：拉起时和 agent 当前的值比，会话中和上一次**请求**的值比，所以 agent 自己切了模式（批准计划之后）不会被 daemon 记着的旧值冲掉。
8. **取消没有 SIGINT 兜底**：`session/cancel`（未答复的请求先按 `cancelled` 答复）；agent 不理就靠 daemon 的取消宽限让句柄脱离。进程是共用的，杀进程会连累别的会话。

**补充（[ADR-69](#adr-69-antigravity-cli-走原生-acp-profile)）**：Antigravity CLI 是一等 agent，复用这一实现，不进通用注册表；它的 ACP profile 有经实测的系统提示、插话、用量和后台唤醒扩展，其余 ACP agent 按本 ADR。

**原因**：ACP 本来就是一条连接多个会话，每会话一个进程要为每个会话付 agent 的启动成本（连 MCP server、拉模型目录），而 ACP agent 也没有会话级环境的需求（Codex 当初改成每会话一个进程，主要原因就是会话级 `env`，ADR-26 修订）；每个 agent 单独一项是因为它们的模型、模式、登录方式、安装方式各不相同，合成一项 `acp` 客户端就得内置 agent 知识（ADR-24）；热增减是因为用户加一个 agent 期望马上能用，重启 daemon 会打断正在跑的会话。

**否掉**：每会话一个进程（见上）；自动 `npx` / `uvx`（在用户机器上下载并执行东西）；声明 `fs` / `terminal` 让 daemon 代理（见 4）；自动 `authenticate`（见 5）；把 `acp` 做成一个 agent、`session.create` 里再选「哪个 ACP agent」（客户端要认识 agent）；用旧的 `models` / `session/set_model`（不在 v1 schema 里）、读草案里的 `PromptResponse.usage`（语义没定：单 turn 还是累计）；没装的注册表 agent 也一直列出（见 3）。

**代价 / 限制**：

- 共享进程：没有会话级 `env`（带了 → `invalid_settings`，用 `agents.acp.<name>.env`）；同一个 agent 的会话在预览的端口归属里共用一个进程组；一个会话把进程搞崩，同一个 agent 的所有会话一起中断（各自标 `error`，下一条消息续接）。
- 思考等级不按模型区分（探测时只看得到默认模型的那一组），换模型后 agent 给出别的等级时，daemon 用探测时那组校验，agent 不接受的值在设置时才报错。
- `max_tokens` / `max_turn_requests` 按规格映射成 `max_turns`，daemon 会把会话标成 `ended`（进程还活着，能继续发消息）。
- Antigravity CLI 的实机结果见 ADR-69。通用 ACP 的 OpenCode 冒烟测试需装对应 CLI 并设 `ANYCON_REAL_AGENT_TESTS=1`；各家 `rawInput` 的形状和 `session/close` 的差异靠宽松解析兜底。

## ADR-48 Claude Code：文件工具不写项目外（可选，默认关）

**背景**：Claude Code 2.1.314 加了设置 `permissions.blockWritesOutsideWorkingDirectories`：Write、Edit、NotebookEdit 在任何权限模式下（含 `bypassPermissions`）都拒绝写工作目录以外的路径。ADR-34 第 9 条担心的正是这类写入：worktree 会话里 agent 往主仓库 `.git/hooks` 写脚本，用户之后在终端里 `git commit` 就会执行它们；现在 adapter 只是不预先放行，`bypassPermissions` / `acceptEdits` 下这道门要靠 agent 自己的权限流程。

**决定**（实现在 `crates/adapters/src/claude_code/process.rs`，见它的 README「启动参数」）：

1. Claude Code adapter 加一个布尔选项 `block_outside_writes`，**默认关**。打开 = 启动参数 `--settings={"permissions":{"blockWritesOutsideWorkingDirectories":true}}`；和 `fast_mode` 的 `fastMode` 合在同一个 `--settings` 里（CLI 只取最后一个 `--settings`）。改它 → `restart_required`（和别的启动参数一样）。
2. 2.1.316 实测：被拦的写入在 `can_use_tool` 之前就被拒，CLI 发 `system/permission_denied`（adapter 已有的 `notice { permission_denied }`）和一条 `is_error` 的 `tool_result`；关掉时同样的写入照常走权限请求。CLI 自己的文件不受影响：plan 模式把计划写进 `~/.claude/plans` 照常成功。2.1.309 收下这个键既不报错也不生效（项目外的写入照常走权限请求）。
3. 选项说明写明**不管 shell 命令**（Bash 里的 `echo > /path` 不受这个设置约束），也不改变已有的沙箱 / 权限模式语义。

**原因**：它补的是「权限模式放得很宽时，文件工具仍然不出项目」这一档，且由 CLI 自己在工具层面执行，adapter 不用解析路径。默认关：一是默认开会悄悄改变现有会话的行为——用户本来批准得了的项目外写入（相邻的仓库、dotfiles）会直接被拒，连权限请求都没有；二是老于 2.1.314 的 CLI 不认识这个键（不报错，也不生效），默认开会给人一种不存在的保护。

**否掉**：worktree 会话默认打开（同一个选项在不同会话里默认值不同不好解释，worktree 会话里写相邻目录的需求一样存在）；adapter 自己按路径拒绝 `can_use_tool`（`bypassPermissions` / 规则放行的调用根本不发 `can_use_tool`，拦不住）；用 `--disallowedTools` 按路径写规则（规则语法挡不住符号链接，也挡不住 `..`）。

**代价 / 限制**：只覆盖 Claude Code 的三个文件工具；shell 命令写项目外仍然只受权限模式和 Claude Code 沙箱约束。CLI 低于 2.1.314 时选项不生效，adapter 不检查版本。

---

## ADR-49 anycon mcp：stdio MCP server 是又一个客户端入口，不暴露审批、不做编排

**已被 [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 部分修订**：「不做编排」只约束 `anycon mcp` 这个入口；daemon 之后会有一个按触发器唤醒的调度者（Twin）。「不暴露审批」不变，Twin 同样不能批准权限。`add_todo` 是在 anycon 拉起的 agent 里也允许的写工具（[spec/daemon.md § 21](spec/daemon.md#21-清单)）。

**[ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 的补充**：daemon 的第二个调度者是流程的运行。`anycon mcp` 本身不变：不调度、不保存状态、不暴露审批，流程的方法不进它的工具。

**背景**：让一个 agent（编码 agent、脚本、别的 MCP 客户端）能看到并操作这个节点上的会话——查已有会话和搜索结果、开新会话派活、给会话发消息并等结果、看改动——有现成的路：它自己跑 `anycon` 命令，或者用 SDK。MCP 是 agent 客户端接外部工具的通用方式，一条「命令 + 参数」的配置就接上，不用教每个 agent 怎么调 CLI。但这里调用方是 agent，不是人：而 anycon 的权限审批（ADR-1、`docs/spec/daemon.md` § 9）存在的意义就是人在回路里；路线图又明确「多 agent 编排」不做。所以要定的是边界，而不只是形状。

**决定**（实现在 `crates/cli/src/mcp/`，用法见 [spec/cli.md § 3.7](spec/cli.md#37-anycon-mcp)）：

1. **形态**：`anycon mcp` 子命令（ADR-17，同一个二进制，不新增二进制、不引入 Node），MCP 的 stdio 传输：换行分隔的 JSON-RPC 2.0，stdout 只写协议消息，日志走 stderr，stdin EOF 即退出。连接层复用 CLI 的（`App::conn`）：默认连本机 daemon（Unix socket / 命名管道，ADR-27），`--hub` / `--node` / `--local` 和其它子命令一致，不发明新的选择方式。**手写最小实现**：`initialize`（版本协商：请求的版本在支持列表 `2025-06-18` / `2025-03-26` / `2024-11-05` 里就回它，否则回最新的）、`notifications/initialized`、`notifications/cancelled`、`ping`、`tools/list`、`tools/call`；未知方法 `-32601`，通知不回复，工具执行失败用结果里的 `isError: true`，协议错误才用 JSON-RPC error。只有 tools：不做 resources / prompts / sampling，也不收 JSON-RPC 批量（2025-06-18 起规范里没有了）。
2. **十一个工具，全部映射到已有的 RPC**，daemon 没有为 MCP 增加任何业务接口（其中 `list_todos`（`todo.list`）和 `add_todo`（`todo.add`）属于清单，见 ADR-54；`add_todo` 不受 `--allow-nested` 限制，见 [daemon.md § 21.8](spec/daemon.md#218-客户端入口)）。前九个：`list_agents`（`agent.list`）、`list_projects`（`workspace.list`）、`list_sessions`（`session.list`）、`read_session`（`session.get` + `session.history`）、`search_sessions`（`session.search`）、`create_session`（`agent.list` + `session.create`）、`send_message`（`session.send`）、`cancel_turn`（`session.cancel`）、`get_diff`（`session.diff`）。agent、模型、思考等级、权限模式及其风险全部来自 daemon 的 `agent.list`，工具里不内置任何 agent 知识（ADR-24）。
3. **`send_message` / `create_session` 的等待**：参数 `wait`（缺省 true）和 `timeout_seconds`（缺省 50，上限 600）。等待靠轮询 `session.history`（按 seq 增量）加 `session.get`，直到**这条消息触发的那一轮**的 `turn_done`：会话忙时 daemon 在 `send` 时就写了 `user_message`、消息进队列，等当前 turn 结束才开新 turn，所以「我的消息之后第一个 `turn_done`」可能是上一轮的；认法是 `session.send` 返回的 `turn_id`（新 turn 立刻开了，或插话进了正在跑的 turn），否则是我的 `user_message` 之后第一个 `turn_start`（插话失败退回队列的，跟到真正处理它的那个 turn）。返回这一轮的文字（上限 30 000 字符，超出保留末尾；工具调用前后的几段之间留一个空行）、会话状态和用量摘要；超时返回 `still_running`，`note` 按实际情况说是 turn 在跑、排在别的 turn 后面还是因 `sessions.max_concurrent` 排队，调用方之后用 `read_session` 查；消息排队时被清掉（会话闲着、它没开过 turn）返回 `dropped`。不用 `session.watch`：一个连接最多 watch 5 个会话，而 MCP 客户端可以并发调用；轮询没有这个限制，也没有断线后要恢复的订阅状态。`read_session` 返回会话状态和最近若干条用户 / 助手消息的文字（每条 4 000 字符、总共约 60 000 字符封顶，不含工具输出），`before_seq` 往前翻页；`get_diff` 只给文件列表和行数，带 `path` 才给那个文件的补丁（10 万字符封顶）。
4. **安全边界**（逐条有测试）：
   - **不暴露权限审批。** 没有批准 / 拒绝权限请求的工具。等待期间会话进入等待审批，立即返回 `waiting_permission`，附请求的标题和种类，并说明要由人在已配对设备上处理。否则一个 agent 可以替另一个 agent 批准权限，审批就从「人在回路」变成「agent 自己点头」。
   - **不能选、也不能驱动危险权限模式。** `create_session` 选了 `risk = dangerous` 的模式、或没指定模式而 agent 的默认模式是危险的，工具级报错并说明原因；`send_message` 对当前处在危险模式的会话（例如人开在危险模式下的会话）同样拒绝，因为那等于驱动一个不问人就跑工具的 agent；`cancel_turn` 和只读工具不受限。模式不在 `agent.list` 里、风险判断不了的，一律不放行（未知不等于安全）。以上都可以用启动时的 `--allow-dangerous-modes` 放开。这是第一道闸；daemon 的 `permissions.allow_dangerous_modes` 仍是更高的上限（它关着的时候危险模式不在 `agent.list` 里，选了也被 daemon 拒绝），两道都要过。工具的 schema 里没有会话级 `env`（也没有 `system_prompt_append`、`max_turns` 等设置），多传的参数一律拒绝（`additionalProperties: false`）。
   - **防递归。** daemon 拉起 agent 进程时在环境里注入 `ANYCON_AGENT=1`，作为构造环境的**最后一步**（`DaemonEnv::for_session`）：daemon 自己的环境、`agents.env`、会话 `env` 都覆盖不了它（`ANYCON_` 前缀本来也在会话 env 的黑名单里）。`anycon mcp` 启动时看到它，`create_session`、`send_message`、`cancel_turn` 返回错误，只读工具照常；`--allow-nested` 放开。这是**防误用的护栏，不是安全边界**：agent 能改自己的环境、能改自己的 MCP 配置。真正的上限是 `sessions.max_concurrent` 和审批本身。
   - **审计身份。** 本机通道的调用方原来一律记成 `local-cli`，审计里分不清是人敲的命令还是 agent 经 MCP 发的。新增本机专用方法 `local.set_client { client: "cli" | "mcp" }`：连接后自报客户端种类，**固定枚举**，daemon 据此把这条连接之后的审计设备名记成 `local-cli` / `local-mcp`（`device_id` 仍是 `local`）；不声明就是 `local-cli`。`anycon mcp` 连上本机 daemon 后第一件事就是声明 `mcp`。只在本机通道生效：经 hub 调用一律 `forbidden`（和其它 `local.*` 一致，而不是静默忽略——静默忽略会让调用方以为声明成功了），经 hub 的连接身份由配对的设备决定。它不是协议方法：不在 `schema/methods.json` 里，和 `local.status` 等一样只在 `docs/spec/cli.md` § 1 登记，因为 Web / SDK 没有「本机进程」这个概念。
   - **不做编排。** MCP server 只是又一个客户端入口：不调度、不在会话之间转发消息、不保存状态（每个工具调用都是对 daemon 的一次查询或操作，连接断了下次调用重连）。「哪个会话做什么、结果怎么传给下一个」的逻辑在调用方。这和路线图「明确不做：多 agent 编排」的界线是：anycon 提供的是和 CLI / SDK 同等的原语（开会话、发消息、读结果），不提供把它们编排起来的东西。

**原因**：

- MCP 是 agent 接外部工具最通用的方式；一个 stdio 命令比让每个 agent 学一遍 CLI 的输出格式更稳，工具的 `inputSchema` 也让调用方知道哪些参数合法。
- 协议面很小（五个方法），而 MCP 规范版本更新很快：手写让每条消息的行为（并发调用、取消、错误区分、超时）完全由我们控制，不为一个小子集背一个 SDK 的依赖树和它的异步运行时约定。
- 不暴露审批、不能选危险模式，是因为审批和模式选择是「人决定 agent 能做什么」的两个点；MCP 的调用方是 agent，把这两个点交给它就等于去掉了人。
- 轮询而不是 watch：见上。

**否掉**：

- **引入 MCP SDK 依赖**：见原因；协议子集小，依赖和版本追随的成本比手写大。
- **做成单独的 Node 包**：要用户多装一个运行时和包，连接层（本机 socket、经 hub 的 Noise）要在 TS 里再接一遍；ADR-17 的出发点就是「用户少装一个东西」。
- **暴露权限审批工具**（哪怕带确认参数或白名单）：调用方是 agent，「确认」可以由它自己填；审批的价值在于做决定的是人。
- **自由文本的客户端名**：本机任何进程都能把自己写成审计里的任何名字（包括一台已配对设备的名字）；固定枚举下审计里只会出现 `local-cli` / `local-mcp` 两个值。
- **daemon 开 HTTP 端口给 MCP**：ADR-27 已经否掉；stdio 由 MCP 客户端拉起，权限就是客户端进程的权限。
- **把 `local.set_client` 做成协议方法**（进注册表、生成 TS 类型）：Web / SDK 用不到，反而让它们的类型里多一个永远 `forbidden` 的方法。
- **经 hub 的连接调用它时静默忽略**：见上，宁可明确拒绝。
- **MCP 的 resources / prompts / sampling、批量请求、`structuredContent` / `outputSchema`**：工具返回的文字块里放紧凑的 JSON 已够用，加了就要为每个协议版本的差异负责。

**代价 / 限制**：

- 工具调用有超时（MCP 客户端自己通常也有，常见 60 秒，所以缺省 50 秒），长 turn 要靠 `wait: false`（或超时后的 `still_running`）加 `read_session` 查询；没有服务端推送，也没有进度通知。
- 护栏可被绕过，必须如实说：`ANYCON_AGENT` 是 agent 可以改的环境变量；有些 MCP 客户端启动 stdio server 时只传一份精简的环境，标记到不了 `anycon mcp`，这时护栏不起作用（哪些客户端这样做、能不能配置，由各客户端决定，这里没有逐个验证）；`--allow-dangerous-modes` / `--allow-nested` 写在 MCP 配置的命令行里，能改自己配置的 agent 可以加上。**这个 server 约束的是 MCP 这个接口，不是对那个 agent 的隔离**：本机用户把它配置给的 agent，如果同时有 shell 能力，本来就能直接跑 `anycon approve`、连 socket——anycon 不是沙箱（`docs/architecture.md § 5.6`）。真正挡在后面的是 `sessions.max_concurrent`、daemon 的 `permissions.allow_dangerous_modes`、审批本身，以及 agent 自己的权限设置。
- `local-mcp` 是自报的：它让审计能分清「人敲的」和「agent 经 MCP 发的」，对付不了故意不声明或声明成 `cli` 的本机进程（它们本来就能直接用 CLI 的身份）。老 daemon 没有 `local.set_client`，审计里仍记 `local-cli`，`anycon mcp` 在 stderr 提示一次。
- 轮询的延迟最多约 1 秒，等待期间每轮两个本机 RPC；`read_session` 不含工具输出，要看完整过程用 `anycon history` 或 Web UI。
- 经 `--hub` / `--node` 连远程节点时，每次连接重连要重新握手；远程连接不声明客户端种类，审计里是配对的设备。
- 并发的 `send_message` 等待各占一个调用任务，没有专门的上限；上限是 MCP 客户端自己的并发和节点的 `sessions.max_concurrent`。

---

## ADR-50 标记送达不确定的用户消息

**背景**：Codex 接受 `turn/steer` 后，需要把消息并入历史，agent 才能读到它。实测在并入之前 interrupt，这条插话可能随 turn 一起丢掉。进程退出时也可能留下还在 driver 命令通道里的插话。队列和 driver 在 daemon 重启时消失。

**决定**：

1. 用 `message_id` 作 Codex 的 `clientUserMessageId`。主 thread 的 `userMessage` 条目带回这个 id 时，adapter 发 `AgentEvent::InterjectionRead`。普通开轮消息以该轮的实际响应或 adapter 报告的正常完成确认。
2. 接受消息时把用户事件和待确认记录原子写入。确认送达时删除待确认记录。在 turn 出错、取消、进程退出、daemon 关闭或恢复时，给失去派发机会且未确认的消息追加 `message_delivery { state: uncertain }`，和删除待确认记录一起提交。由此保证迟到的回调和重复启动只留下一个标记。
3. 当前 driver 拒收、消息仍待确认时按到达顺序退回积压。旧 driver 的迟到失败只补记尚缺的标记。
4. Web 给对应消息显示「可能没有送达」和「重发」，CLI 打印警告。用户决定是否再发。细节见 daemon.md § 7.5。

**2026-12-22 修订**：Claude Code 从 2.1.332 起也能插话。确认来自 `command_lifecycle` 的 `started`，和 Codex 一样按消息自己的 id 匹配。模型来不及并入的插话由 CLI 单独跑一轮，仍算在当前 turn 里：daemon 已经把它记成这个 turn 的插话，前一轮就收尾的话它会被标成送达不确定，而它随后又会被处理。见 daemon.md § 7.5。

**原因**：显式确认能区分已读与结果不明；按 id 匹配能区分文字相同的消息。把待确认状态写进库，重启后仍能告诉用户哪些消息需要检查。

**否掉**：自动重发（agent 可能读过）；把旧 driver 的插话插回新 turn 后面的队列（会打乱顺序）；在既有 `user_message` 上改状态字段（事件流只追加）。

**代价 / 限制**：

- 每条新接受的消息多一次待确认表写入，再在确认或标记时清理。旧历史没有这项记录，保留已有事件。
- 确认丢失或缺乏判定依据时，已经读到的消息也可能显示不确定。Antigravity 可以确认正常完成 turn 的那条插话；同一轮里被取代或被拒的插话即使在正常收尾时也会标记。可恢复错误发生在首条响应之前时，原生会话可能已经保存了开轮消息，Web 只给这条消息提供一个重发入口。
- daemon 重启时队列不会自动重放。启动恢复把留在待确认表里的消息转为历史里的送达标记。

---

## ADR-51 Claude Code 的模型表来自 CLI 的 `initialize`，内置表只兜底

**背景**：Claude Code adapter 的模型表原来是代码里的一张内置表，随 adapter 发版维护。新模型出来（比如 Fable 5.2），要等 anycon 发版才出现在下拉框里，重启 daemon、「重新检测」都没用。CLI 没有列模型的子命令，但 stream-json 的 `initialize` 控制请求回的 `models[]` 就是 CLI 自己的模型清单（和终端里 `/model` 看到的一致，随账号、组织设置、CLI 版本变），每项有 `value`、`resolvedModel`（别名实际指向的完整 id）、`displayName`、`description`、`supportedEffortLevels`、`supportsThinkingOff`、`disabled`。原来不用它，是因为要起完整的 CLI，对每 10 分钟一次的周期探测太重。

**决定**（实现在 `crates/adapters/src/claude_code/probe.rs`、`models.rs`，规格见 [spec/daemon.md § 5.4](spec/daemon.md#54-各-agent-的探测方法)）：

1. **什么时候问**：只在完整探测（daemon 启动、`agent.list { refresh: true }`、二进制路径或版本变了、`agents.claude-code` 配置变了）时起一个 `claude` 进程发 `initialize`。cheap 探测不起进程，沿用 adapter 实例里记下的上一次清单（同一路径、同一版本才沿用）。
2. **探测进程**：会话的固定参数，加 `--strict-mcp-config`（不拉起用户的 MCP server）、`--settings={"disableAllHooks":true}`（不跑 hooks）、`--no-session-persistence`（不写会话记录）；cwd 是 workspace 之外的临时目录；这一步最多 20 秒，同时受探测总超时约束。不用 `--bare`：它不读 OAuth 登录，问到的清单会和用户实际能用的不一样。
3. **怎么转换**：每个模型以**完整 id** 列一次（别名行取 `resolvedModel`），别名（`opus`、`fable`…）排在后面，描述里写它当前指向谁；`default` 行不单列，它指向的模型标为默认、排第一；`disabled` 的不列。思考等级取 `supportedEffortLevels`，`supportsThinkingOff` 时前面加 `off`；CLI 不给默认等级，就沿用内置表里同一模型或同系列别名的默认，都没有用 `medium`。
4. **问不到**（报错、超时、回执里没有 `models`、进程退出）：本进程里问到过就沿用上一次的，否则用内置表。用户配置的模型（`~/.claude/settings.json`、环境变量）和 `additional_models` 照旧追加在后面，`allow_custom_model` 不变。

**原因**：

- CLI 是权威来源。哪些模型能用取决于账号、组织设置（零数据保留排除的模型标 `disabled`）和 CLI 版本，内置表只能猜。
- 新模型通常跟着 CLI 的新版本出来：用户升级 CLI，cheap 探测发现版本变了，daemon 补一次完整探测，新模型就出现了，anycon 不用发版。服务端放出、CLI 没升级的，点「重新检测」或重启 daemon。
- 以完整 id 列出、而不是照搬 CLI 的行：以前存下来的 `claude-opus-5-5` 之类（会话设置、`default_model`、客户端记住的上次选择）仍然对得上，思考等级照常可选。CLI 给 `resolvedModel` 就是为了让调用方做这种对应。
- 开销可以接受：一次约 4 秒（2.1.311 实测冷启动 3.8 秒），只发生在完整探测时。

**否掉**：

- **把模型表放进 JSON 文件**：打包进二进制，和写在代码里一样要发版；放在用户机器上让用户自己改，`agents.claude-code.additional_models` 已经是这个（完整的 `ModelInfo`，含思考等级）；从远端（anycon.ai 或 hub）下发，daemon 要多一条对外连接，要处理离线和来源可信的问题，还要有人维护这份表，结果也不如 CLI 自己给的准。
- **照搬 CLI 的行**（`default`、`opus` 当 id）：存下来的完整 id 都会变成「自定义模型」，没有思考等级可选；`default` 也不是一个模型。
- **周期探测也发 `initialize`**：每 10 分钟起一次完整的 CLI，太重。
- **用 `--bare` 起探测进程**：见上。

**代价 / 限制**：

- 完整探测多 4 秒左右，再加关进程的时间。
- 探测进程仍会加载用户的插件和 skills。插件里的 hooks 被 `disableAllHooks` 关掉了；插件带的 MCP server 会不会也被 `--strict-mcp-config` 挡住，没有逐个验证。
- 服务端新放出的模型，CLI 版本没变时要等下一次完整探测（重新检测、重启、改配置）。
- daemon 重启后第一次完整探测问不到时用内置表，不读 `agent_cache` 里上一次的结果：那里存的是合并后的列表，分不出哪些来自 CLI。
- CLI 清单里没有 `[1m]` 变体，4.6 的 `[1m]` 不再出现在下拉框里，仍可作为自定义模型填写。
- 默认模型跟着 CLI 走（不同账号可能是 Sonnet 或 Opus），不再固定是 Opus 5.5。

---

## ADR-52 Claude Code advisor：做成 adapter 选项，不进协议，不判断是否生效

**背景**：Claude Code 的 `--advisor <model>`（2.1.325 实测；`--help` 不列出）让主模型在关键决策点咨询一个更强的模型。流里因此多出两种 content block：`server_tool_use`（name `advisor`）和 `advisor_tool_result`。目前只有 Claude Code 有这个概念。

**决定**（实现在 `crates/adapters/src/claude_code/`）：

1. 做成 Claude Code adapter 声明的 `text` 选项 `advisor_model`，`choices` = `off` + 模型列表，默认 `off`，不加进 `SessionSettings`。别的 agent 以后有同类功能时各自声明选项。不用 `select`：daemon 在每个 turn 之前都会按当前 `AgentInfo` 重新校验已存的 select 值，而 Claude 的模型列表在两次探测之间会变（内置表 / CLI 的 `initialize`、账号变化、`additional_models` 被删），存着的 advisor 一旦掉出列表，会话就会一直 `invalid_settings`。
2. 没有人校验值：daemon 对 `text` 只检查是字符串（最长 4096 字节；写入时和每个 turn 之前都一样），adapter 只检查选项的类型。`--advisor=<值>` 是单个 argv 元素，不会被解析成别的选项；CLI 不认的值让 CLI 启动时自己报错（走已有的启动失败报错）。列表只是给用户挑的，Web UI 在当前值不在列表里时仍显示它。不内置「执行模型 ↔ advisor」的配对表。
3. 配对不合法时 CLI 只在 stderr 打一行警告，会话照常跑但不用 advisor（2.1.325 实测）。adapter 不捕获这行警告、不发通知、不判断 advisor 是否生效，因为这不是 CLI 承诺的稳定行为；用户从会话记录里有没有 Advisor 调用来判断。advisor 模型名无效时 CLI 启动即失败，走已有的启动失败报错；用户之后改掉选项再发消息就行，哪怕这是个全新的会话：第一次拉起没到 `system/init`，adapter 在 `launch_args.conversation_started` 里记着对话没建立过，下次用新的 `--session-id` 而不是 `--resume`（`docs/spec/daemon.md` § 7.4）。
4. advisor 调用翻译成已有的 `tool_call` / `tool_result`（name `advisor`，category `other`）。建议内容多数是加密的（`advisor_redacted_result`），不进任何事件，结果为空；明文的（`advisor_result`）进 `output`，出错的（`advisor_tool_result_error`）以错误码作 `output` 并标 `is_error`。
5. 改它 → `restart_required`（和别的启动参数一样）。

**否掉**：
- 通用的「按会话自由启动参数」：Codex 走 app-server RPC、ACP 走 `session/new`，都不经过 argv，所以并不通用；还会让远程客户端能塞任意 flag。
- 协议一等字段：只有一个 agent 有这个概念，抽象容易定错。
- 按 stderr 警告判断是否生效：见第 3 条。

---

## ADR-53 会话标注：「待处理」是布尔标记，未读是已读水位，都和归档分开

**已被 [ADR-59](#adr-59-follow_up-是只提醒一次的完成后提醒由-daemon-消费不是待处理书签) 部分取代**：第 1 条里「显示成完成后提醒还是待处理由会话状态推出、清除只有显式操作」、第 4 条里「标了的会话每一轮结束都发通知」、第 6 条里「标了的会话停下来进待处理页和计数」。`follow_up` 现在只提醒一次，完成时由 daemon 清掉，不再有「待处理」这个显示。其余条目仍然有效。

**已被 [ADR-87](#adr-87-自动关闭的周期项归档它派出的会话归档不算会话活动) 部分修订**：第 3 条里「`archived` 会动它」改为归档不动 `updated_at_ms`，取消归档仍然动。

**背景**：会话多了以后，一个跑了很久的分析在结束后会沉到列表很靠后的位置，用户已经忘了它。需要两样东西：用户手动标「这个结束后要我处理」，以及自动的「停下来之后还有没看过的输出」。

**决定**（实现在 `crates/daemon` 的 sessions 表、`crates/protocol` 的 `SessionSummary` / `SessionChanged`、web 的 `features/session/marks.ts`）：

1. **`follow_up: bool`**：用户设的标注，只能由 `session.set_marks`（局部更新，只改传了的字段）改。不存「是否已触发」：显示成「完成后提醒」还是「待处理」由会话当前状态推出（运行 / 排队 / 等审批 = 前者，其余 = 后者），所以给已经停下来的会话标一下就等于「稍后处理」书签，也没有「触发」和「清除」之间的竞态。清除只有显式操作（「已处理」、取消标记）；打开会话、发新消息都不清除。
2. **`read_seq: u64`**：已读水位，客户端用 `session.mark_read { seq }` 上报，daemon 取 `max(现有, min(seq, last_seq))`，只增不减。未读 = 会话没在跑、没归档、`last_seq > read_seq`，由客户端算。用水位而不是布尔值，是因为「turn 结束置未读」和「用户看了置已读」是两个设备上并发的写，布尔值会被晚到的事件重新置位；水位取最大值，重复、乱序都无害。所有配对设备共享同一个水位：手机上看过，电脑上的红点就消失。
3. **改这两个字段都不动 `updated_at_ms`**：它决定「最近活跃」的排序，标一下或看一眼不该让会话在列表里跳起来。`archived` 会动它。
4. **通知**：标了 `follow_up` 的会话每一轮结束发 `follow_up` 类别的通知，不再发 `turn_finished`，也不受 `notify.turn_finished` 的 `when_unwatched` / `never` 限制（标记本身就是用户的明确要求）。单独一个类别，是为了账号的通知偏好里能单独开关，不会因为用户关了 `turn_finished` 的推送，标记就悄悄失效。外层仍然只有类别和会话 id，hub 看不到任何会话内容。
5. **存储**：`sessions` 表加 `follow_up`、`read_seq` 两列（迁移 `0003_session_marks.sql`，存量会话的 `read_seq` 回填成 `last_seq`，升级后不会所有旧会话一起亮）。导出带 `follow_up`，不带 `read_seq`；导入的会话按已读处理。
6. **提醒的位置**：左栏顶部「待处理」组（等得最久的在最上面）、项目页筛选、标签页标题和 PWA 角标的计数（待审批 + 待处理，未读不计入）、页面在前台时的 toast；细节见 [web.md § 4.6.1](spec/web.md#461-完成后提醒和未读)。

**否掉**：
- **和 `archived` 合成 `flags` 位图**：`archived` 是生命周期状态，有行为约束（不能发消息、不会从积压队列起 turn、运行中归档返回 `busy`、要处理 worktree、列表默认过滤、导出有 `--exclude-archived`），新标注没有任何行为约束；而且 `archived: bool` 已经在发布的协议和导出格式里，改成位图要破坏它。后面再加纯标注类的 flag，就加独立列和字段，并进 `session.set_marks`。
- **只存在浏览器的 IndexedDB 里**：换设备看不到，daemon 也不知道该给哪些会话发提醒。
- **给所有完成的会话自动加未读红点、不做手动标记**：会话一多全是红点；两者互补，所以都做，未读只管「看过没有」，待处理管「我要不要回来处理」。
- **打开会话就清掉「待处理」**：用户可能只是看一眼，处理没完；清除必须是明确的动作。

**代价 / 限制**：

- `read_seq` 在节点上全设备共享，同一节点被多人配对时会互相影响（和 `archived`、待审批的现状一致）。
- 页面在后台时不上报已读；运行中也不上报，会话停下来或离开会话页时才补报一次。
- 旧 daemon 不认 `session.set_marks` / `session.mark_read`，Web 不为它们做降级；web 和 daemon 要一起升级。

---

## ADR-54 清单、决策档案和 Twin：都在 daemon 上，Twin 不能批准权限

**已被 [ADR-89](#adr-89-会话里的-agent-可以替用户派发清单项开始流程运行) 部分修订**：anycon 拉起的 agent 里运行的 `anycon todo run` 不再一律拒绝。它带上自己的会话，节点只在那个会话当前这一轮是人发消息开的时候接受，记成那个人经这个会话派发的。agent 仍然不能修改、关闭、删除清单项，`anycon mcp` 仍然没有派发的工具。

**已被 [ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 部分修订**：daemon 上的调度者包括 Twin 和流程的运行；运行里的会话在同一个 worktree 里接力，交接除了「经过」还有步骤声明的输出。不能批准权限、对外的动作留给人，这两条对运行同样成立；agent 改不了流程，它的输出要成为下游步骤的任务时，缺省先由人放行。

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：判断后端可以远程管理（`node.set_judge_backend` / `node.delete_judge_backend`）：`agent` 种类的后端直接配，`api` 种类要节点口令，远程不能设 `api_key_env`，用 `api_key_env` 或回环地址的后端仍然只能在机器上改。第 4 条里「API 的地址和密钥只写在那台机器的 `config.toml` 里，不能远程设置」据此修订。

**第 8 条第 2 步的实现修订**：派发之后，会话引起的状态不写进清单项的 `state`，而是作为算出来的 `Todo.activity`（`working` / `waiting` / `review`）在每次返回这一项时现算；`state` 只由人设置（[spec/daemon.md § 22.3](spec/daemon.md#223-关联和-activity)）。

**第 10 条的修订（2026-11-25，周期项的间隔规则和 `auto_close`）**：周期项多一种 `kind = interval`（一天里每隔 N 分钟一次、到某个时间为止，另有 `days` / `every_min` / `until` 三个字段），和一个模板上的开关 `repeat.auto_close`；还有手动执行一次的 `todo.repeat_now`（[spec/daemon.md § 26.9](spec/daemon.md#269-周期项和-pr-事件4b)）。`interval` 做成新的 `kind`、而不是给 `daily` 等加字段，是为了旧客户端读到它显示「重复规则看不懂」，而不是把它当成一天一次的规则、报告一个错误的时间。`auto_close` 是对「`state` 只由人设置」的一个例外：模板开着它时，Twin 对这个模板复制出来的某一项执行 `done`，daemon 除了把处理人交回给人，还把这一项的 `state` 设成 `done`，不进待验收。理由：每隔几小时巡查一次这类任务，如果每一份都要人验收才关闭，下一个时间点会因为「上一份还没关闭」一直被跳过。限度：只有人在模板上明确打开它才生效（和 `repeat` 其余部分一样，agent 不能设置）；只对这个模板复制出来的项生效；只在 Twin 的 `done` 时关闭（`hand_back`、`wait`、提问从不关闭）；模板被删或选项被关掉之后回到原来的行为；关闭记在这一项的「经过」里（`state` 事件，发起者是 `repeat` 加模板 id）和审计里。

**已被 [ADR-87](#adr-87-自动关闭的周期项归档它派出的会话归档不算会话活动) 部分修订**：`auto_close` 关闭一项时，也归档它派出的本机会话。

**已被 [ADR-65](#adr-65-周期项的跨次状态模板上一张键值表agent-经-cli-读写) 部分修订**：周期项的模板可以打开一张跨次的「键 → 值」状态表，派出的会话里的 agent 经 `anycon todo state` 读写它（[spec/daemon.md § 26.11](spec/daemon.md#2611-周期项的跨次状态)）。这修订了「否掉」里的「给 agent 一个往清单项里写的工具」和第 4 条最后一句「agent 没有往清单项里写的工具」：写的只是这张表，不是清单项的标题、正文或「经过」，这两处对清单项本身仍然成立；表要由人在模板上打开，缺省关。

**已被 [ADR-56](#adr-56-twin-可以使用别的节点daemon-作为受限设备配对范围由被使用的节点定) 部分修订**：第 12 条的「daemon 之间不通信」改为默认不通信，用户建立 Twin 连接之后，一个节点的 daemon 作为另一个节点的受限设备，在它的清单里记项并派发；Twin 没有功能开关，未配置时不运行；「否掉」里的主 Twin 仍然不做，「代价」里的「不会跨节点编排」「预算不联动」只对没有连接的节点成立。第 8 条的四步之后多一个第 5 步。

**第 4 步的实现修订**（4a 的 daemon 和 CLI 已实现；4b、4c 尚未实现；规格见 [spec/daemon.md § 26](spec/daemon.md#26-twin)）：第 4 条的「判断」不让模型循环调用工具。每次唤醒是**一次**判断调用：daemon 把交给 Twin、在范围内的项连同之前的结果发给分拣后端，模型对每一项从固定的几个动作里选一个——派发、问你、问顾问、等、交回给你、标成待验收——并写明理由；daemon 逐条校验之后确定性地执行。第 4 条原来的设想是 `agent` 后端为一个带 `anycon mcp` 工具的 agent 会话，`api` 后端带一组固定工具。改的理由：两种后端走同一条路，`agent` 后端的一次性调用（§ 25.1）本来就没有工具；模型能做的事被限定在枚举的动作和枚举的项上，被注入的内容最多让它对清单里的某一项选错动作，不能读别的会话、不能改清单的文字；每个决定都有一条可以审计的记录；不用给 `api` 后端实现工具调用。代价是一次唤醒里拿到的上下文是固定的：它不能自己去读某个会话的全文，只看得到交接用的那几条结果。问顾问是唯一的二次调用，每项每次唤醒最多一次。另外，`Todo` 多一个处理人字段 `handler`（`me` / `twin`，第 2 条的「处理人只有我和 Twin 两种」）：它和 `state` 不同，daemon 会在你接手和交回时写它。

**第 3 步的落地顺序**：决策档案分两半实现。前一半是规则本身（存储、确认、生效时检查的字数上限、注入派发出去的会话），没有任何模型调用；后一半是从会话里提炼规则和判断后端。第 3 条的「过期」标记要等 Twin 的运行记录引用规则才有依据，挪到第 4 步；第 12 条的规则同步由 Web 实现，只有已确认过的全节点规则能同步。见 [spec/daemon.md § 23](spec/daemon.md#23-决策档案)。两半和同组同步均已实现（daemon、CLI、TS SDK 和 Web）；Web 以持久化的最后期望重放，同组差异由「对齐」处理。

**第 3 步后一半的决定**（规格见 [spec/daemon.md § 23.9](spec/daemon.md#239-提炼) 和 [§ 25](spec/daemon.md#25-判断后端)）：

- **只发决策点的摘录，不发整段会话。** 决策点由 daemon 确定性地挑出来：带了话的权限答复、提问的回答、插话、取消之后的那条消息。摘录里「用户说的」和「agent 写的上下文」分开、各有上限，一次最多 40 个决策点、24 KiB。这样花费有上限，发出去的内容也少；用户在普通消息里说的做法挑不出来，要手写或「记成规则」。
- **手动提炼，自动的要打开开关。** 手动是在一个会话上点「提炼规则」；打开 `rules.extract_auto` 之后，空闲 30 分钟以上的会话由 daemon 定期提炼。不在每个 turn 结束时跑：每轮都调模型太贵，而且一个决定常常要等后面的对话才看得清。每个会话有水位，同一个决策点只会被成功提炼一次。
- **两种 API 格式**：Anthropic Messages 和 OpenAI Chat Completions。后者也覆盖兼容这个格式的网关和本地模型服务。`http://` 只接受回环地址，给本机的网关用。
- **花费按调用次数限，不按金额**（`judge.daily_calls`，所有位置合计，失败的也算）：各家价格不一样，agent 后端多半报不出钱数；每次调用的输入和输出都有上限，限了次数就限住了花费。
- **`agent` 后端用一次性调用，不开会话。** 提炼不需要工具，也不该出现在会话列表里。Claude Code 能把工具全关掉；Codex 关不掉，只能放在只读沙箱里。
- **否掉**：让模型直接提出生效的规则（理由同第 3 条）；把提示和回应存下来方便调试（那是一份会话内容的副本，所以只记字节数和 usage）；按语义去重（又要一次模型调用，去重只认规范化之后一字不差的，意思相同的靠模板里列出已有规则让模型避开，再由人否决）。

**背景**：三个需求其实是一件事。用户想有一份自己的清单，记下现在或之后要处理的事；想让一个常驻的 agent（下称「Twin」）自己醒来看清单，把在它范围内的事做掉，拿不准的去问更强的模型或者问用户本人；还想让 Twin 判断时依据的是用户自己的做法，这些做法从用户已有的会话里提炼，并在之后的问答里不断补充。清单是入口，决策档案是依据，Twin 是执行者，「Twin 问、用户答、答案进档案」把三者连成闭环。

它和已有的四条决定冲突：路线图「明确不做」里的多 agent 编排和 issue 看板（ADR-1）；ADR-49「审批的价值在于做决定的是人」；`docs/spec/daemon.md` § 1「daemon 不自己调用任何模型 API」；ADR-5「hub 不存任何内容」。所以要定的是哪些让步、哪些不让。

**决定**：

1. **三个部件都在 daemon 上。** 清单、档案、Twin 的运行记录存 daemon 的 SQLite，唤醒用 daemon 自己的定时器和事件，客户端经已有的 E2E 通道读写。前三步（见第 8 条）hub 没有任何新数据；新行为只有一个丢弃请求体的重定向（`POST /capture`，[ADR-55](#adr-55-web-ui-以待处理为首页手机用底部标签栏twin-不是一个聊天窗口) 第 3 条）。
2. **清单**是按节点的个人清单（`todo.*`，规格见 [spec/daemon.md § 21](spec/daemon.md#21-清单)）。处理人只有「我」和「Twin」两种；不做标签、里程碑、看板视图，不和外部 issue 系统同步。这是它和「issue 看板」的界线。
3. **决策档案**是一条条规则，不是一段人设。每条带出处（哪个会话的哪个 seq，或者哪次提问）和状态（待确认 / 已确认 / 已否决）。信号来源是事件流里已经结构化的东西：`permission_resolved`（选了哪个选项、拒绝理由、问答的答案）、计划的「继续规划」和修改意见、插话、取消之后的改口。**自动提炼出的规则一律是待确认，由人在已配对设备或本机确认后才生效**；生效的规则经 `system_prompt_append` 注入 Twin 和它派出的会话。档案只影响判断，不影响任何权限。
   - 手写的规则、以及回答审批和问答时用户点「记成规则」产生的规则，直接是已确认。
   - 注入有固定的字数上限。超过上限时不截断、不自动挑：提示用户合并或停用几条。
   - 每条规则记着最近一次被注入和被引用的时间，长期没用到的标成「过期」、不再注入，但留在档案里，可以恢复。daemon 从不自动删除规则。
4. **Twin 分成「判断」和「干活」两半。**
   - 干活永远是普通会话：在项目的 worktree 里（ADR-34），走 adapter，和人开的会话没有区别。
   - 判断（分拣清单、决定派给谁、决定问谁、提炼规则）用哪种后端，由用户配置：`agent`，一个由 daemon 按触发器唤醒的 agent 会话，工具是 `anycon mcp` 加清单工具；或者 `api`，daemon 直接调用一个模型 API，只给它一组固定的工具（读写清单、开会话、读会话、提问、提出规则）。「问更强的模型」是同一种选择：指定另一个 agent 的模型，或者另一个 API 模型。
   - 后端按任务分开配：分拣、提炼、顾问三个位置各选各的，缺省都跟随分拣。分拣跑得最频繁，适合便宜的模型；顾问只在拿不准时被问到，不带任何工具，只回答问题。
   - API 的地址和密钥只写在那台机器的 `config.toml` 里，不能远程设置（和 `agents.*` 同一条理由，ADR-43）；在已经配好的后端之间选哪一个，可以在已配对设备上改。
   - 每次唤醒不依赖上一次的对话上下文：状态在清单和档案里。
   - 几个会话接力做同一件事也围着清单项转，不靠续接上一个会话：每个会话一轮结束时，daemon 把 agent 的最后一段话记进这一项的「经过」（只追加）；在同一项上再派会话时，第一条消息带上正文和之前各次的结果。会话用完即弃，清单项是那份一直在的文档，用户看得见、改得了。agent 没有往清单项里写的工具，这份记录由 daemon 从事件流里取。
5. **Twin 自己不能批准权限；无人值守靠 agent 自己的自动审批模式。**
   - Twin 没有批准 / 拒绝的工具，两种后端都一样；anycon 不新增任何自动答复权限请求的路径。
   - 它派出的会话默认用 agent 自带的自动审批模式：adapter 在 `AgentInfo` 的权限模式上声明一个 `unattended` 标记（ADR-24，daemon 和客户端不内置「哪个模式叫 auto」），取第一个带这个标记、风险不是 `dangerous` 的模式。现在是 Claude Code 的 `auto` 和 Codex 的 `auto_review`，都由 agent 自己的审查器放行常规操作，风险是 `normal`。用户可以换成任何非危险模式；危险模式不能选。agent 没有这样的模式、或者它当前不可选时，退回 agent 的默认模式，那就是每个请求都等人。
   - 审查器拒绝的动作（`notice`：`permission_denied` / `auto_review`）、agent 仍然要问人的请求、问答和计划，照常走已有的通道等人处理（[spec/daemon.md § 9](spec/daemon.md#9-权限请求)、通知 `permission_requested`），清单上这一项显示为「等你决定」。
   - Twin 自己的工具里没有 push、合并、删除。派出的会话在自动审批模式下能做什么，由 agent 的审查器和 agent 的权限规则决定。
   - **对外的动作默认留给人。** 从清单派发的会话带一个由 adapter 声明的选项「不 push、不开 PR」：Twin 派出的默认开，手动派发时由用户选。adapter 把它翻译成 agent 自己的拒绝规则（Claude Code 是启动时 `--settings` 里的 `permissions.deny`，和 ADR-48 的开关走同一条路；Codex 和 ACP agent 有没有等价的做法，实现时逐个核实，没有的 agent 不声明这个选项，界面上写明）。做完的改动停在 worktree 的分支上，清单项进「待验收」，push 和开 PR 由用户验收后在会话里让 agent 做。这是按命令模式匹配的规则，挡的是照常干活的 agent 顺手 push，挡不住存心绕开的（写个脚本再跑）；它不是边界，边界仍是 agent 的审查器。
   - 之后如果要 anycon 自己按规则放行，那是「委托范围」，另立 ADR。形状先定下来：两张由人写的短清单，「自动放行」和「先问我」，各有条数上限，同一个动作两张都匹配时「先问我」赢；daemon 确定性地执行，模型不参与判断。档案永远不能放宽它。
6. **agent 加进清单的项，Twin 不自动处理。** 会话里的 agent 可以往清单里记一项（MCP 的 `add_todo`，或者直接跑 `anycon todo add`），这一项标着来源是 agent，并且是「未收下」的（`unreviewed`，[spec/daemon.md § 21.2](spec/daemon.md#212-todo)），要人收下之后 Twin 才会碰。否则一个被注入的会话可以经清单指挥 Twin。
   - 来源靠 `todo.add` 上一个自报的 `agent: true`：`anycon mcp` 总是带，`anycon` CLI 在 anycon 拉起的 agent 里（`ANYCON_AGENT`）也带。自报只会让一项更不被信任，所以任何连接都能带、不用校验；只看连接种类（`local-mcp`）不够，经 hub 连接的 `anycon mcp` 和直接跑 CLI 的 agent 都不在里面。
   - 未收下的项有自己的上限，agent 占不满清单。
   - 这是护栏，不是边界：agent 清掉环境变量再跑 CLI 就绕过去了。真正限制 Twin 能被指挥去做什么的，是第 4 步的范围设置（它只进用户逐个打开的项目）和它派出的会话「不 push、不开 PR」（第 5 条）。
7. **hub 不存清单。** 节点离线时客户端显示本地缓存的清单，离线期间的增改留在客户端本地，节点回来后重放（`todo.add` 按客户端生成的 id 幂等，和「未发送」的消息同一套做法，[protocol.md § 7.1](protocol.md#71-默认行为hub-不排队)）。之后如果要做 hub 侧的副本，条件见下面「否掉」。
8. **顺序**，每一步都能单独发布：(1) 清单：存储、RPC、Web 页面、CLI、MCP 的 `add_todo`，没有模型调用；(2) 手动派发：在某一项上让 agent 处理，开一个 worktree 会话，会话状态回写到这一项；(3) 决策档案：提炼、确认、注入；(4) Twin 自动唤醒：触发器、分拣、提问、预算、暂停开关。
9. **团队 / 多人合作不在这里。** 清单、档案、审计的表不为「一个节点多个人」预留字段。
10. **Twin 的触发不只是「清单变了」。** 另外两类，都在第 4 步：
    - 周期性的清单项：一项可以带一个周期（「每个工作日早上」），到点生成这一次要处理的项。不另起一套定时任务系统，周期项就是清单的一部分，看得到、停得掉。
    - 它派出的会话对应的 PR 有了新情况：检查失败、被合并或关闭、有了评审意见。daemon 已经用 `gh pr view` 轮询 PR 的状态和检查结果（[spec/daemon.md § 10.1](spec/daemon.md#101-每会话-worktree)），在这上面扩展：现在的轮询只在开了 PR 自动归档时才跑，也不取评审意见，这两处要补。不接 webhook，hub 不参与；`gh` 没装或没登录时这类触发不存在。
11. **Twin 的运行约束**（第 4 步，具体数值在那一步的规格里定）：
    - 同一项连续派发失败到上限就停，转成「等你决定」并写明原因，不无限重试。
    - 派出的会话长时间没有任何进展算卡住，同样转成「等你决定」。
    - Twin 同时在处理的项有上限，并且总给人留出 `sessions.max_concurrent` 里的名额。
    - 每次唤醒留一条运行记录：因为什么醒、看了哪些项、对每一项做了什么决定和理由、花了多少。没有事可做的唤醒只留记录，不发通知。
    - 可以试跑：让 Twin 对当前清单走一遍判断，只给出它打算怎么处理，不派发、不提问、不改清单。
    - 人接手就让开：用户在 Twin 派出的会话里发了消息，这一项就算用户接手，Twin 不再处理它，直到用户把它交回去。
12. **多个节点：每个节点一个 Twin，节点之间默认什么都不共享。**
    - 清单、档案、Twin、预算、运行记录都按节点各有一份，互不依赖；一个节点离线不影响别的。daemon 之间不通信，hub 不参与。
    - **分组由用户定。** 节点有一个文本的分组名（和节点显示名放在一起，`[hub] group`，缺省为空，进远程修改的白名单所以已配对设备能改，`node.info` 里给出），比如「家里」和「公司」。分组名为空的节点自成一组。跨节点的两件事只在同组之内发生，而且都由客户端做：
    - 清单合并显示：客户端把所选节点的清单并成一个列表，每项标着所属节点；节点过滤器可以按分组一次选中。新建时选节点（选了项目就落到项目所在的节点）。把一项移到另一个节点是客户端在目标节点新建、在原节点删除，只对还没关联会话的项开放，跨分组时要再确认一次。
    - 规则同步：规则分「只在这个节点」（缺省）和「同组节点」两种范围。范围是同组的规则，在用户新建、确认、修改、否决、停用、启用、删除或改成同组时，来源节点成功后由那台 Web 设备把各目标的最后期望（文字、状态、同组，或删除）持久化，再发给同组的每个节点；规则 id 全局唯一，重发不会多出一条；离线的节点等它回来后重放（和第 7 条同一套做法）。待确认的规则不同步：它的出处指向提炼它的那个节点上的会话。另有「对齐」操作，比较同组节点的规则并列出差异，由用户选。
    - 分组是客户端遵守的约定，不是访问控制：一台设备能往哪些节点写，仍然只取决于它和哪些节点配过对。

**修订的旧决定**：ADR-1 和路线图的「不做 issue 看板」收窄为第 2 条的界线；ADR-49 的「不做编排」只约束 `anycon mcp` 这个入口本身（它仍然不调度、不保存状态），daemon 从第 4 步起有一个调度者；`docs/spec/daemon.md` § 1 的「不调用模型 API」在判断后端选 `api` 时不再成立，实现第 3 步时改那一节。ADR-49 的「不暴露审批」和 ADR-5 不变。

**原因**：

- 放在 daemon：内容只能在 daemon 和客户端之间（ADR-5），Twin 要读会话历史、开会话，这些本来就只有 daemon 能做。
- 判断后端可配置：两种各有用处。`agent` 不需要用户再配一个 API 密钥，用的是他已经登录的 agent；`api` 可以用便宜的小模型做分拣，不占 agent 订阅的限额，而且它手里只有 daemon 给的那组固定工具，没有 shell 和文件工具。对 `agent` 后端，「只能用这些工具」是接口上的约束，不是隔离（和 ADR-49 说的一样）。
- 干活不走 API 后端：那等于在 daemon 里再写一个编码 agent。
- 不给 Twin 批准能力，而用 agent 的自动审批模式：Twin 的调用方是模型，把批准交给它和 ADR-49 否掉的是同一件事。agent 自带的审查器是另一回事——它是 agent 产品自己的权限机制，用户手动开会话时本来就能选，adapter 已经把它标成 `normal`；Twin 用它没有给任何一方新的能力。没有它，要跑命令的清单项都会停下来等人，Twin 就做不完多少事。
- 自动审批模式之外不再加一层 anycon 的规则：先看审查器实际拦下和放过了什么，再决定委托范围长什么样。
- 提炼的规则要人确认：会话内容、仓库文件和网页里都可能有注入的指令，未经确认就生效的规则会把一次注入变成长期生效的指令。
- 对外的动作留给人：改错了的文件留在 worktree 里，看 diff 就能发现、丢掉就行；push 和 PR 是别人看得见、撤不干净的。无人值守时把这一步留成「待验收」，代价只是多点一下。
- 运行约束和运行记录：无人值守的东西出问题时没有人在看，所以失败要有上限、卡住要能发现、每个决定要查得到理由；试跑让用户在打开自动处理之前先看它会怎么做。
- 规则要有上限和过期：注入的字数直接占每个会话的上下文；只进不出的档案会越来越长、越来越互相矛盾。只标过期不删除，是因为判断「没用」的依据（多久没被引用）并不可靠。
- 每个节点一个 Twin：活在哪台机器上，Twin 就得在哪台机器上——项目、仓库、agent 的登录状态都不会跟着走；一个「主 Twin」在活所在的机器睡着时同样干不了。而且用户的节点常常分属不同的场合（家里的、公司的），它们的清单和规则本来就不该混在一起。
- 默认不共享、同步由客户端做：规则的文字里可能有公司的信息，自动同步到所有节点会把它带到家里的机器上。规则生效本来就要人在某台设备上确认，而这台设备正好和它要同步的节点都配过对，由它转发不需要任何新的通道。
- 无状态唤醒：长对话的上下文会被压缩、会漂移，也没法审计；清单和档案是用户看得见、改得了的状态。
- hub 不存清单：节点离线时 Twin 本来就不能干活，hub 侧副本换来的只是「节点离线时，在一台设备上加的项另一台设备也能看到」，不值得为它改 ADR-5 和 ADR-21 已经定下的「hub 不暂存任何消息字节」。

**否掉**：

- **hub 存清单（明文）**：hub 就持有了用户内容，和 ADR-5 冲突。
- **hub 存清单的密文副本，现在就做**：没有账号级密钥（[architecture.md § 5.1](architecture.md#51-密钥)），要由 daemon 生成一把清单密钥、经 E2E 通道发给每台已配对设备，吊销设备时轮换；daemon 仍是唯一的合并者，hub 只存一份最新密文和离线设备追加的密文操作。hub 多看到的元数据是清单更新的次数、大小和时间。它和可选的离线队列（ADR-21，还没实现）是同一类东西，等离线队列做了、并且第 7 条的客户端重放被证明不够用，再单独立 ADR。第一步的 `todo.add` 幂等已经为它留了路。
- **让 Twin 批准权限，哪怕带白名单**：见原因；白名单属于委托范围，要人写、daemon 执行，不能由模型判断。
- **派出的会话用危险模式（不问就跑）**：自动审批模式有审查器把关，危险模式没有；无人值守时出错没有人看着。
- **在 daemon 或客户端里写死「Claude Code 用 `auto`、Codex 用 `auto_review`」**：违反 ADR-24，agent 改了模式名或多了一个 agent 就要发版。
- **提炼成一段自由文本的人设**：没有出处就没法确认、没法撤销某一条，也分不清哪句话来自被注入的内容。
- **把 Twin 做成一直不结束的长会话**：见「无状态唤醒」。
- **给 agent 一个往清单项里写的工具（中途记笔记、改正文）**：交接需要的是每一轮的结果，daemon 从事件流里就能取到；多一个写工具就多一个被注入的会话改写清单的入口。之后真要 agent 中途记笔记，再定它怎么标识自己是哪一项派出的会话（ACP agent 一个进程服务所有会话，拿不到按会话的环境变量）。
- **让 Twin 自己写「技能」（做某类事的步骤）并在之后自动加载**：各个编码 agent 已经有自己的技能和项目说明文件，anycon 再做一层是重复，而且自动加载的、由模型写的指令是又一个注入面。「这类事该怎么做」写成一条规则，走确认。
- **聊天软件里的入口（在 IM 里记一项、回答 Twin 的问题）**：需求是真的，但消息会以明文经过那个平台，和「内容只在 daemon 和客户端之间」不一致。要做也是 daemon 侧自己连出去的可选项，单独立 ADR、单独写清楚谁能看到什么。
- **Twin 在节点之间移动**：Twin 每次唤醒不带上下文（第 4 条），它的全部状态就是清单和规则；项目不会跟着移动，移过去也只能处理那台机器上的活。要换机器用的是数据目录的备份和恢复。
- **一个主 Twin 管理多个节点**：要让 daemon 作为客户端去连别的节点（现在它只接受连接），主节点离线就全部停摆，也不提高可用性（见原因）。换来的是统一的预算和跨节点排优先级，目前不值这个代价；真要做时，每个节点上的派发可以原样复用，只需补 daemon 之间的连接。
- **规则默认同步到账号下所有节点**：见原因。
- **把分组存在客户端本地**：每台设备各有一份，手机上分好了、电脑上没有，同步的范围就取决于恰好在哪台设备上点确认。
- **另起一套定时任务（cron 式的提示词）**：见第 10 条，周期项已经覆盖，而且不会多出一份清单之外的、用户看不到的待办。
- **接 webhook 收外部事件**：要 hub 或 daemon 对外开入口；轮询 PR 状态已经够用。
- **规则超过上限时自动截断或让模型挑**：用户不知道哪几条没生效。
- **daemon 直接调 API 来干活**：见原因。

**代价 / 限制**：

- 多个节点的预算不联动：每个节点各算各的。几台机器用同一个 agent 订阅时，它们共用一份额度却互不知情，只能靠各自碰到限额时让路。
- Twin 不会跨节点编排：「先在 A 上改接口，再在 B 上跟着改」要用户自己拆成两项。
- 同组节点的规则可能暂时不一致：某个节点长期离线，或者确认规则的那台设备没和同组的全部节点配对。靠回来后的重放和「对齐」补上。
- 清单按节点存：有几台节点就有几份清单；节点离线时只能看缓存、改动要等它回来；离线期间两台设备改了同一项，后重放的覆盖先重放的。
- 判断后端选 `api` 时，清单、档案和会话摘录由 daemon 直接发给配置的那个模型服务，不经 hub；选 `agent` 时发给那个 agent 自己的模型服务，和普通会话一样。README 的隐私模型要写明这一点。
- `ANYCON_SESSION_ID` 只注入 `driver` 不是 `acp` 的 agent：ACP agent 是一个进程服务它的所有会话（[ADR-47](#adr-47-acp-adapter每个-agent-一个-adapter一个进程服务它的所有会话)），进程环境里放某一个会话的 id 对别的会话是错的，而且 ACP 按环境区分连接池，放了就成了一个会话一个进程。所以从 ACP agent 里加的项没有来源会话（`ANYCON_AGENT` 照放，项照样标成 agent 加的）。
- Twin 和用户自己的会话共用 `sessions.max_concurrent` 和 agent 的用量限额，第 4 步要有预算、给人留名额、能一键暂停。
- 自动审批的质量是 agent 的，不是 anycon 的：审查器放过了不该放的动作，anycon 没有第二道闸，只有 worktree 的路径边界、审计和事后的 diff。哪些 agent、哪些账号能用自动审批模式也由 agent 决定。
- 每一步都改变威胁模型（第 1 步：anycon 拉起的 agent 多了一个不用 `--allow-nested` 的写工具，清单的内容进了 daemon 的数据库和浏览器的本地缓存，分享入口在没有这个处理的 service worker 接管时（含升级后、用户还没接受更新的旧版本）会让分享的文字经过 hub；之后：规则会进系统提示、daemon 自己发起会话），到那一步要同时改 [architecture.md § 5.6](architecture.md#56-威胁模型)、两份 README 的隐私模型和 `SECURITY.md`。
- `system_prompt_append` 只有 Claude Code 和 Codex 支持（[spec/daemon.md § 6.3](spec/daemon.md#63-各-agent-的映射)），档案注入不进 ACP agent 的会话。

---

## ADR-55 Web UI 以「待处理」为首页，手机用底部标签栏，Twin 不是一个聊天窗口

**已被 [ADR-58](#adr-58-手机上的主导航回到左侧抽屉) 部分修订**：第 2 条里手机的底部标签栏和第 3 条里「手机底栏正中的「＋」」不再成立，手机的主导航回到左侧抽屉。首页、四个顶层去处和其余各条不变。

**已被 [ADR-61](#adr-61-twin-和规则合成一个入口放在左栏底部待处理和清单放到节点过滤下面) 部分修订**：第 2 条里「标签的位置……之后加功能不挪」：左栏的导航区挪到了节点过滤下面，Twin 不再是一行导航，入口是左栏底部带状态的一行。

**背景**：ADR-54 加了清单、决策档案和 Twin。现在的 Web UI 围着会话转（左栏是项目和会话的树，首页是节点首页），前提是每件事都由用户当场发起、看着做完。有了 Twin，用户更多是在交代事情、处理等他的事、验收结果；等他的事的种类从权限请求一种变成七八种，Twin 派出的会话他多半不会打开。设计见 [spec/web.md § 14](spec/web.md#14-加入清单和-twin-之后的界面)。

**决定**：

1. **首页是「待处理」**：所有等用户的事（权限请求、计划、提问、接入请求、出错、待验收、agent 记的项、待确认的规则）放进一个跨节点的队列，分「现在 / 待验收 / 稍后」三段，尽量在行内处理完。角标只算「现在」段。
2. **四个顶层去处**：待处理、清单、会话、Twin。桌面在左栏，会话树保留在它下面；手机用底部标签栏（待处理、清单、＋、会话、更多），取代左侧抽屉。标签的位置从清单那一步起固定，之后加功能不挪。
3. **记一项是全局动作**：手机底栏正中的「＋」，桌面一个单键，命令面板、会话里选中的文字、主屏图标的快捷方式、别的应用的分享都落到同一个输入条。只要求一行字，节点离线也能记。分享入口用 POST，由 service worker 拦下，内容不进 URL；hub 只为没有这个处理的 service worker 接管的情况（还没激活、升级后旧版本仍在管、service worker 不可用）留一个丢弃请求体（不解析、不存、不进日志）的重定向。
4. **对 Twin 说话就是记一项**，没有聊天窗口。Twin 的状态是一个状态条和一页运行记录。
5. **空间切换**：节点过滤器升级为按分组（ADR-54 第 12 条）切换，对四个去处同时生效，角标和数字只算当前空间。
6. **通知点开落在「待处理」里的那一条**，不在通知上放批准按钮。权限请求不提供任何不展开详情就能答复的入口，也没有滑动操作。
7. **验收页先给结论再给 diff**，底部固定三个动作：通过、再改改、不要了。push 和开 PR 是通过之后的可选一步。
8. **Twin 派出的会话不逐条进左栏的树**，收成每个项目一行。

**原因**：

- 页面和会话标记曾经同名：[ADR-53](#adr-53-会话标注待处理是布尔标记未读是已读水位都和归档分开) 把用户手动标的会话叫「待处理」，这一页也叫「待处理」，当时两者是同一个意思，所以不改名；左栏的「待审批」「待处理」两个置顶组并进这一页。已被 [ADR-59](#adr-59-follow_up-是只提醒一次的完成后提醒由-daemon-消费不是待处理书签) 部分取代：会话上的标记改叫「完成后提醒」，不再进这一页，页面名字仍然是「待处理」，只放需要用户决策的事。
- 首页换成待处理：用户打开应用的理由变成了「有什么在等我」。按会话找等他的事，要一个个点进去；合成一个队列，清完就可以走。
- 分三段、角标只算一段：卡着正在跑的活的事（审批、提问）和不急的事（确认规则）混在一个数字里，数字就没人看了。
- 手机用底部标签栏：现在的主导航在左侧抽屉里，要先够到左上角的菜单按钮；去处从一个变成四个之后，每次切换都要两步、还在拇指够不着的地方。
- 「＋」在正中、只要一行字：记一项的成本决定清单有没有人用。任何必填项都会让人想「回头再记」。
- 不做聊天窗口：Twin 每次唤醒不带上下文（ADR-54 第 4 条），一个聊天窗口会让人以为它记得上一句。交代的事落在清单里，看得见、改得了、能撤回。
- 不在通知上批准：推送里只有类别和会话 id，service worker 没有解密后的请求内容；在通知上点「允许」就是不看内容批准。能做到的是点开之后详情和按钮同时在眼前。
- 验收先给结论：手机上看完整 diff 很慢，多数时候摘要、改动统计和测试结果就够决定「通过」还是「点进去细看」。
- 折叠 Twin 派出的会话：否则一天下来左栏全是用户没打开过的会话。

**否掉**：

- **保留会话树当首页，把清单做成又一个节点内的页面**：改动最小，但等用户的事仍然散着，记一项要先选节点再进页面。
- **Twin 占一个底部标签**：它的产出在清单里、要人处理的在待处理里，剩下的是偶尔看的监督页；占一个标签，就得在第 3 步之前留一个空位或者之后挪位置。
- **手机上用汉堡菜单加四个入口**：见原因。
- **通知上的「允许 / 拒绝」按钮**、**滑动批准**：见原因。
- **看板视图、拖拽排序、稍后提醒**：前两个是 ADR-54 划在界线外的；稍后提醒的时间只能存在一台设备上，换台设备就不对，要做得先让 daemon 存它。
- **分组的标记色**、**对出错会话的「忽略」标记**：同一个理由，只能存在一台设备上。出错的会话靠归档和 7 天的期限离开「待处理」。
- **分享入口用 GET（`/capture?title=&text=&url=`）**：分享的文字会进 URL，没有这个处理的 service worker 接管时就留在 hub 和反代的访问日志里。
- **按空间拆成两个独立的应用图标或登录**：公司和家里若在不同的 hub，它们本来就是两个站点；在同一个 hub 上再拆，等于要用户登录两次、配对两遍。

**代价 / 限制**：

- 已有用户的首页和手机导航都变了。第一次打开新版本时要有一屏说明，原来的节点首页仍然在「更多 → 节点」里。
- 「待处理」要合并每个在线节点的 `permission.list`、`todo.list` 等几份数据；节点离线时那一部分是缓存，页面上要标明。
- 分享入口和主屏图标的快捷方式取决于浏览器和系统对 PWA 的支持，不是每个平台都有；没有的平台只是少一个入口。
- 没有这个处理的 service worker 接管时（还没有已激活的、仍是旧版本在管、service worker 不可用），从别的应用分享来的文字会随那一次 POST 到达 hub（hub 把它丢弃、不解析、不存、不记日志，但它经过了 hub 和它前面终止 TLS 的反代，反代看得到请求体），而且那一次分享不会被记下。被浏览器停掉的 service worker 会被 `fetch` 事件唤醒，不在此列。
- 权限请求的推送现在不带请求 id，点开只能定位到那个会话最早的一条未决请求；一个会话同时有几条时可能不是触发推送的那一条。

---

## ADR-56 Twin 可以使用别的节点：daemon 作为受限设备配对，范围由被使用的节点定

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：`twin.enabled` 和 `twin.accept_links` 现在可以在已配对设备上重新打开，要节点口令；关掉仍然自由。下文「只能收紧、不能远程放宽」据此修订。

**第 6 条的实现修订**（规格见 [spec/daemon.md § 27](spec/daemon.md#27-twin-连接)）：Twin 的判断按 ADR-54「第 4 步的实现修订」做成了一次判断调用、结构化的计划、daemon 确定性执行，没有工具。所以跨节点也不需要「工具多一个 `node` 参数」和本机 socket 上的代理：分拣的 `dispatch` 多一个 `node` 字段，由 A 的 daemon 自己以 Twin 设备的身份在 B 上记项、派发。代价里「A 上任何一个会话里的 agent 都能经本机 socket 在 B 上派活」因此不再成立：A 上没有任何「经 A 调 B」的方法，别的本机进程只能像用户一样往 A 的清单里记项、交给 Twin（agent 记的项要人先收下）。B 上的白名单、推送过滤、范围、短码只接受 Twin 设备这几条照原样。

**背景**：[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 12 条定的是每个节点一个 Twin、daemon 之间不通信，并否掉了「一个主 Twin 管理多个节点」。两件事让它要修订：

- Twin 是一个功能，不是每个节点都要用。只想在一台机器上配判断后端的用户，别的机器上仍然有活要干。
- 一个账号下的多个节点常常都是同一个人的电脑。「先在 A 上改接口，再在 B 上跟着改」现在要用户自己拆成两项、分别盯着。

ADR-54 否掉主 Twin 的三条理由里，「daemon 只接受连接」是工程量，「主节点离线就全部停摆」只对「主 Twin」这种形态成立，「家里和公司的节点不该混在一起」仍然成立。所以要定的是：怎样让一个节点的 Twin 用上另一个节点，而不变成账号下的节点自动互通。

下面用 A 指跑判断的节点，B 指被使用的节点。

**决定**：

1. **Twin 没有功能开关，只有用没用。**
   - `node.info.capabilities.twin` 只表示这个版本的 daemon 支持 Twin，和 `capabilities.todo` 一样。
   - 状态从配置推出来，不另存：**未配置**（没有可用的判断后端，或者范围里一个项目都没有）、**运行**、**暂停**。未配置时 daemon 不起 Twin 的定时器、不调用模型、不发 Twin 的通知，界面上只有一个设置入口；清单、手动派发、决策档案照常可用。
   - `config.toml` 里有两个机器级的硬关，缺省都是 `true`，互不影响：
     - `[twin] enabled`：`false` 时这台机器不跑 Twin 的判断（不唤醒、不调用模型），不管判断后端和范围配没配。
     - `[twin] accept_links`：`false` 时这台机器不接受别的节点的 Twin：已有的 Twin 连接被断开（设备记录和它的范围设置保留，重新打开后还能用），新的 `twin` 种类配对被拒绝。
     - 四种组合都有意义：都开是缺省；只关 `enabled` 是「自己不跑 Twin，但给别的节点干活」；只关 `accept_links` 是「自己跑 Twin，不让别的节点使用」；都关是这台机器上没有任何无人值守的派发。
     - 两个键都进远程修改的白名单，但和 `preview.enabled` 一样只能收紧、不能远程放宽（[ADR-43](#adr-43-远程修改节点配置白名单安全相关的只能收紧)）；都热加载。
     - `enabled = false` 不影响 A 作为设备已经建立的 Twin 连接本身，只是没有判断在用它们；`node.info` 里给出这两个键的当前值，A 的节点表（第 6 条）把 `accept_links = false` 的节点标成不可用。
2. **A 的 daemon 持有一个客户端设备身份，作为 B 的一台已配对设备。** 这条关系叫「Twin 连接」。不新增节点对节点的通道：握手、重连、吊销、审计都是已有的设备那一套，流量照样经 hub，是 E2E 的密文。
   - **一个节点一个 Twin 身份**，和浏览器一样：同一个身份分别和每个 B 配对，每条 Twin 连接就是这个身份和一个 B 的一次配对。它在 hub 上是一台设备、一条连接，不论连接了几个 B。
   - A 的 daemon 因此同时扮演两个角色：作为节点，接受设备的连接；作为 Twin 设备，以设备身份连 hub、向 B 发起握手和请求。两条 hub 连接互不相干。
   - **独立的密钥**，存在 A 的数据目录里，只有 daemon 进程读。不复用 A 的节点密钥，也不复用 A 上 CLI 的客户端身份。
   - **设备种类是 `twin`**（`DeviceKind` 新增的值）。种类在配对握手的 `ClientInfo` 里，B 把它和公钥一起落盘，之后不变。在 B 的设备列表里它显示成「A 的 Twin」。B 吊销它，只断开这一条 Twin 连接；在账号设置里移除这台设备，断开它和所有 B 的连接。
   - **只能由人建立**：在一台同时和 A、B 配过对的设备上点「让 A 的 Twin 使用 B」。那台设备让 B 生成一个 16 位短码，经 E2E 交给 A，A 的 daemon 用它走短码配对（[ADR-29](#adr-29-短码不经过-hub)）。短码不经过 hub，也不用人输；这个短码只接受 `twin` 种类的设备，普通短码和接入码不接受 `twin` 种类。两台机器的本机 CLI 上有等价的命令。
   - **单向**：A 能使用 B 不等于 B 能使用 A，要双向就建两条。A 和 B 的分组名不同（ADR-54 第 12 条）时，建立前再确认一次。
   - **账号**：不要求 A 和 B 在同一个账号里，能配上对就够了。Twin 设备第一次配对时归入那个 B 所在的账号（短码配对的新设备都是这样）；之后它和别的 B 配对，hub 按已有设备的规则要求那个 B 也在这个账号里，和浏览器一样。A 自己作为节点属于哪个账号不受影响。
   - Twin 连接建立和被吊销时，B 给它所有的已配对设备发 `node.security_event` 和 `notify { security }`，并写审计。
3. **B 按设备种类限制能调用的方法和推给它的通知，都由 B 的 daemon 强制。** 别的设备种类的权限不变。
   - **方法**：`twin` 设备只能调一张白名单：读节点和 agent 的信息、读对它开放的项目、在清单里新建项、派发它自己建的项、读和取消它派发的会话、看这些会话的改动。名单之外一律 `forbidden`，新增的方法默认不在名单里。明确不在名单里的：答复权限请求、改节点配置、配对 / 接入 / 吊销设备、直接开会话和发消息、文件浏览、附件、预览、决策档案的读写、别人建的清单项和别人开的会话。
   - **通知**：daemon 现在把会话列表的变化（标题、最后一条消息的摘要）、权限请求（命令、工作目录）、清单的变化（正文）、接入请求、安全事件、项目和 agent 的变化推给所有在线的设备。对 `twin` 设备只推三样：它自己建的清单项的 `todo.changed`、它派发的会话的 `session.changed`、它 watch 的会话的 `session.event`。别的一律不推，也不给它发 `notify`；新增的通知默认不推。只限制方法而不限制推送，A 照样看得到 B 上所有会话的摘要、所有权限请求的命令和所有清单项的正文。
4. **判断在一处，干活在各个节点。** 跨节点的动作只有一种：在 B 的清单里记一项并派发它（ADR-54 第 8 条第 2 步的派发）。
   - B 上这一项和本机派发的没有区别：worktree 会话、状态回写、「经过」、待验收。权限模式由 B 的 daemon 按 ADR-54 第 5 条选（第一个带 `unattended` 标记的非危险模式），请求方不能指定危险模式；「不 push、不开 PR」对 Twin 来源的派发恒为开。用户在客户端合并的「待处理」里照常验收，不需要新界面。
   - B 不需要配判断后端。B 自己也可以有 Twin，两者互不干涉：A 的 Twin 只读写它自己在 B 上建的项；这些项的来源记为「A 的 Twin」（`TodoSource` 新增一种，带节点 id），B 的 Twin 不处理它们。
   - A 上的清单项记着它在别的节点上派出的项。那些项每一轮的结果由 A 的 daemon 取回，记进 A 这一项的「经过」，之后的判断和接力围着 A 的这一项转。
   - **不转派**：来源是 Twin 的项，任何 Twin 都不能再把它派到第三个节点。
   - B 上的会话注入的是 B 的决策档案，由 B 的 daemon 注入。A 的规则不随派发过去；规则在同组节点之间的同步仍是 ADR-54 第 12 条由客户端做的那一套。
   - B 离线或拒绝时，A 上这一项按 ADR-54 第 11 条处理：等待，到上限转成「等你决定」并写明原因。
5. **范围由被使用的节点定。** B 上对每条 Twin 连接各有一份设置：开放哪些项目（缺省一个都没有，逐个打开）、同时几个会话、每天的预算、用哪个 agent 和模型。它存在 B 上、由 B 执行，改法和本机 Twin 的范围相同；A 的请求超出时 B 拒绝并说明原因。给人留出 `sessions.max_concurrent` 名额的规则同样适用。范围和预算按请求方存：本机 Twin 一份，每条 Twin 连接一份。
6. **Twin 从 Twin 连接的记录知道有哪些节点可用**，没有另一份注册表。
   - 每次唤醒，A 的 daemon 给判断后端一张表：每个已连接节点的名称、分组、是否在线、对它开放的项目、可用的 agent、剩余的并发名额。
   - 工具集不变，涉及节点的工具多一个 `node` 参数，缺省是本机。
   - 两种判断后端都只和 A 的 daemon 说话，由 A 的 daemon 代理到 B。`agent` 后端的 `anycon mcp` 仍然只连本机；Twin 设备的密钥不出 daemon 进程，预算、运行记录和审计都在 A 的 daemon 里。
   - **代理只在 A 的本机 socket 上提供**，不对经 hub 连到 A 的设备开放：一台只和 A 配过对的设备（比如丢了的手机）不能借 A 用到 B。
   - 本机 socket 的权限是本机用户的（[ADR-27](#adr-27-本机-cli-走-unix-socket)），daemon 分不出连上来的是判断后端还是别的进程：A 上任何会话里的 agent、任何本机进程，都能经它在 B 对 A 开放的范围里派活。`ANYCON_AGENT` 的拦截（`--allow-nested`）只是护栏。
7. **hub 不参与判断和内容。** 它接受 `twin` 种类的设备，配对、认证、路由都和别的设备一样；多看到的元数据是「A 的 Twin 这台设备和 B 配了对」以及两者之间流量的大小和时间。清单项的正文和会话内容仍只在 E2E 通道里。
8. **顺序**：ADR-54 的四步之后的第 5 步，单独发布。前面几步现在就要留出来的四处，免得到时改协议：
   - 第 2 步的派发是 daemon 的一个方法（从一项开 worktree 会话、关联、回写、套用「不 push、不开 PR」），不由客户端拼 `session.create` 再回写。
   - `TodoSourceKind` 之后要能加「某个节点的 Twin」，客户端遇到不认识的来源按「不是人加的」显示。
   - 第 4 步的范围、预算和运行约束按请求方存，不假设请求方只有本机 Twin。
   - Twin 在审计里的身份不写死成本机的一个固定名字。

**修订的旧决定**：

- ADR-54 第 12 条的「daemon 之间不通信」改为：默认不通信；用户建立 Twin 连接之后，A 的 daemon 作为 B 的一台 `twin` 设备经 hub 连接 B。清单、档案、预算、运行记录仍然按节点各有一份。
- ADR-54「否掉：一个主 Twin 管理多个节点」：账号下自动管理所有节点、统一清单和档案的主 Twin 仍然不做；做的是逐对、单向、由人建立的 Twin 连接。
- ADR-54「代价」里的「Twin 不会跨节点编排」和「多个节点的预算不联动」在已连接的节点之间不再成立：A 的 Twin 看得到 B 给它的名额和预算。没有连接的节点之间照旧。
- ADR-43 的白名单多两个键：`twin.enabled` 和 `twin.accept_links`，都只能收紧。
- [architecture.md § 5.1 / § 5.4](architecture.md#51-密钥) 的「每个 daemon 一对密钥」「客户端和每台 daemon 单独配对」在实现时补上 daemon 的 Twin 设备身份。
- ADR-29、[ADR-36](#adr-36-账号内接入账号负责路由daemon-负责开门)、[ADR-49](#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排) 不变：Twin 同样不能答复权限请求，`anycon mcp` 仍然不做编排。

**原因**：

- 不做功能开关：范围默认为空、只处理交给 Twin 的项，已经是「不用」的状态；再加一个缺省关的开关，只是多一个要解释的状态。硬关留给机器的主人，和 `preview.enabled` 是同一种东西。
- 硬关拆成两个键：「这台机器自己做判断」和「这台机器给别的节点干活」是两件事，风险也不同——前者是本机的模型调用和派发，后者是另一台机器能让这里的 agent 干活。只想当干活节点的机器不该靠「故意不配判断后端」来表达，那是可以被已配对设备远程配上的；写在 `config.toml` 里、远程只能收紧的键才是机器主人的决定。
- 用设备身份而不是新通道：hub 的路由、配对记录和「一台设备一条连接」都建在「daemon 和客户端设备」这对关系上。A 作为 B 的设备，hub 的路由一行不用改，吊销和审计也是现成的。
- 独立的密钥和种类：复用 A 上 CLI 的身份，B 就分不清来的是人还是 Twin，吊销 Twin 也会吊销人的 CLI；种类经握手认证并落盘，B 才能据此限制方法。
- 在 B 上强制白名单：A 的判断可能被注入，A 的机器也可能被入侵。`anycon mcp` 的约束在调用方的接口上，是护栏；这里约束在被调用的 daemon 上，是边界。方法和推送一起限制，这道边界才同时管住「能做什么」和「能看到什么」。
- 一个节点一个 Twin 身份：和浏览器一样，hub 上只多一台设备、一条连接；单独停掉一条连接由那个 B 吊销配对就够了，不需要每条连接各有一个身份。
- 代理不对 A 的已配对设备开放：现在一台设备被盗，影响止于它配过对的节点；代理一旦经 hub 开放，只和 A 配过对的设备也能用到 B。
- 跨节点只做「记一项并派发」：B 上的每件事都挂在清单项上，用户看得见、能验收、能撤回；直接开会话会绕过这些。它也正好沿用 ADR-54 第 4 条「判断」和「干活」的拆分，所以 B 不需要判断后端。
- 范围存在 B：存在 A 上，A 被入侵就等于 B 全开。
- 单向、逐对、由人建立：账号的权限很小是整个设计的前提（ADR-36、[architecture.md § 5.6](architecture.md#56-威胁模型)），账号下的节点自动互通会破坏它；家里的节点能用公司的节点，也不该反过来就成立。
- 用短码配对而不是账号内接入：发起接入要带账号登录态，daemon 没有；短码配对的新设备不需要登录，归入 daemon 所属的账号。16 位短码由机器转交，没有手输的负担，也没有 ADR-29 里 8 位短码的残余风险。
- 密钥留在 daemon 里、由 daemon 代理：`agent` 后端是一个有 shell 的进程，它能读到的身份就是它能直接使用的身份。

**否掉**：

- **daemon 用节点密钥直接互连**：要改 hub 的路由和握手里的角色，而且「A 作为节点」和「A 的 Twin」共用一个身份，吊销不开。
- **让 Twin 用 `anycon mcp --node B`，或者给 agent 注册多个 MCP server（每个节点一个）**：用的是 A 上 CLI 的全权设备身份，约束只在 MCP 接口上；密钥在 agent 进程读得到的目录里；预算和运行记录分散在各个进程。
- **账号下的节点自动互通**、**默认双向**：见原因。
- **主 Twin（统一的清单和档案）**：ADR-54 的理由不变，活、项目和规则都属于各自的机器。
- **Twin 在 B 上直接 `session.create`**：见原因。
- **B 的范围由 A 设置**：见原因。
- **用接入码（ADR-36）建立连接**：见原因。
- **缺省关闭、要手动打开的功能开关**：见原因。
- **一个 `twin.enabled` 同时管本机判断和接受 Twin 连接**：见原因；它表达不了「自己不跑 Twin，但给别的节点干活」。
- **来源是 Twin 的项可以继续转派**：两个互相连接的节点可以把一项来回派，预算和责任都说不清。

**代价 / 限制**：

- 威胁模型变了。现在「daemon 机器被入侵」不在范围内，影响止于那台机器；有了 Twin 连接，A 被入侵、A 的判断被注入，或者 A 上任何一个会话里的 agent 被注入（它们和判断后端共用本机 socket，第 6 条），就能在 B 对它开放的项目里让 agent 干活。上限是 B 的范围设置、B 上 agent 的审查器和「不 push、不开 PR」。实现时要同时改 [architecture.md § 5.6](architecture.md#56-威胁模型)、两份 README 的隐私模型和 `SECURITY.md`。
- 内容会跨机器：A 上清单项的正文会写进 B 的数据库，B 上会话的结果会取回 A。经 hub 的仍是密文，但它到了另一台机器上。
- daemon 之间也经 hub：hub 不可达时，同一个局域网里的两个节点也连不上。直连要等 P2P（路线图「之后再说」）。
- A 离线时，A 派到 B 的项不再有人推进；B 自己的清单和 B 自己的 Twin 不受影响。
- 每个节点的 Twin 在 hub 上是一台设备、一条连接，不论连接了几个 B；`multi` 模式下占它所在账号的设备和连接配额。A 的 daemon 在 hub 上因此有两条连接：节点的一条，Twin 设备的一条。
- 一个 Twin 身份只属于一个账号：它能连接的 B 都要在这个账号里。
- 按设备种类的白名单是新的权限面：每个方法都要有「`twin` 设备调用被拒绝」的测试，每个通知都要有「不推给 `twin` 设备」的测试；新增方法或通知时要决定它进不进名单。
- 旧版本的 daemon 不认识 `twin` 种类，不能被使用；建立连接前按 `capabilities.twin` 判断。
- 每次唤醒的节点表占判断后端的上下文，连接的节点和开放的项目多了要截断，截断规则在那一步的规格里定。

---

## ADR-57 daemon 每天向 anycon.ai 检查一次新版本，只提示不下载

**已被 [ADR-70](#adr-70-daemon-更新用-github-来源证明离线校验并在启动失败时回滚) 部分修订**：第 8 条的「不下载、不安装」及「否掉」里的自动安装改为缺省关闭、可由机器主人开启或手动触发。第 1 条增加本机 `anycon update` 显式检查的入口。安装的信任边界和代价见 ADR-70。

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：ADR-43 的白名单标准不再是「改错了顶多不方便」，放宽类的键也能远程改（要节点口令）。`update.*`（`check` / `auto` / `remote`）仍然不在白名单里：要不要对外联系、要不要自动安装，是机器主人在机器上做的决定（[ADR-70](#adr-70-daemon-更新用-github-来源证明离线校验并在启动失败时回滚)）。

**[ADR-95](#adr-95-hub-和-web-ui-单独编号单独发布) 之后**：`releases.json` 的 `latest` 只是 anycon 的版本。hub 另有版本号，出了新版不会出现在这个提示里。

**背景**：自建的人没有渠道知道出了新版本（安全修复也一样），只能自己去看 GitHub Releases（[SECURITY.md](../SECURITY.md)「自建用户如何获知安全更新」）。项目方也不知道有多少 daemon 在跑、跑的是哪些版本和平台：hub 的统计只覆盖公共 hub，自建的完全看不到。两件事可以用同一个请求解决，但第二件是统计，要说清楚、默认可以关。

**决定**：

1. **只有 daemon 做**，大约每天一次 `GET https://anycon.ai/releases.json`。回应是 `{ "latest": "X.Y.Z", "url": "…", "published_at": "…" }`，多出来的字段忽略。CLI 的其他子命令、`anycon mcp`、SDK、hub、Web UI 都不发这个请求。
2. **请求里没有标识**：只有 `Host` 和 `User-Agent: anycon/<版本> (<os>; <arch>)`（`os` / `arch` 是 Rust 的 `std::env::consts`，如 `anycon/0.3.1 (linux; x86_64)`）。没有账号、设备、节点、安装的 id，没有查询串、cookie 或别的头。这个格式是对外的约定：anycon.ai 的统计脚本按它解析。
3. **项目方用这些请求数活跃的 daemon，并照实写出来**：anycon.ai 的服务器和它前面的网络服务商（目前是 Cloudflare）看得到请求的 IP 地址、时间和 User-Agent（版本、系统、架构）；项目把这些请求记在访问日志里最多 30 天，用来按国家、版本和平台数活跃的 daemon，之后只留计数。文档不写「项目看不到 IP」。
4. **缺省开，机器主人可以关**：`config.toml` 的 `[update] check = false`（热加载），或环境变量 `ANYCON_UPDATE_CHECK=0`（`1` 打开，盖过文件，和别的 `ANYCON_*` 覆盖一样）。`update.check` **不进** `node.set_config` 的白名单（[ADR-43](#adr-43-远程修改节点配置白名单安全相关的只能收紧)）：要不要联系第三方是机器主人在机器上做的决定，已配对设备既不能远程打开它，也不能远程关掉（关掉虽然是收紧，但它不是安全边界，不值得为它在名单里开一个口子）。`anycon init` 打印一行说明这个检查和关法。
5. **开发构建不联系 anycon.ai**：带 `debug_assertions` 的构建（`cargo build`、`cargo test`、`just dev`、e2e 默认用的 `target/debug`）缺省不检查，`ANYCON_UPDATE_CHECK=1` 才检查。测试夹具和 e2e / dev 脚本另外显式关掉（`ANYCON_UPDATE_CHECK=0`，或嵌入 daemon 时 `UpdateCheckOptions::off()`），所以拿正式构建跑这些也不出网。测试用的地址只能由嵌入 daemon 的代码给（本机回环地址上的 `http://`），没有配置键或环境变量能把 daemon 指向别的主机。
6. **节奏**：daemon 起来之后随机 2–10 分钟做第一次，之后 24 小时加随机 0–60 分钟；失败从 2 小时起翻倍退避，最多 24 小时。上次成功 / 尝试的时间和结果存在数据目录的 `update-check.json`，重启不多发。按墙上时钟算。
7. **网络和回应**：只用 HTTPS（webpki 根证书）；整次 10 秒超时；回应体最多 16 KiB；不跟随重定向（不是 200 就算失败）。回应不可信：`latest` 必须是严格的 `X.Y.Z` 并且比运行的版本新才算有更新；给用户看的链接由版本号拼成 `https://github.com/anycon-ai/anycon/releases/tag/v<版本>`，回应里的 `url` 不用。失败只记 debug 日志（连续 3 次失败时一行 warn），日志里没有回应的内容。
8. **在哪里提示**：`node.info.update_available { latest, url, checked_at_ms }`（有更新的版本时才有，旧 daemon 没有）；Web UI 节点设置「关于」；`anycon doctor` 的 `update` 一项（开关、上次检查、新版本，总是 ok）；第一次看到某个新版本时一行 info 日志。不下载、不安装、不弹通知。

**原因**：

- 提示新版本对自建用户有实际价值，尤其是安全修复；一天一次的小请求代价很低。
- 不带任何 id：数「每天有多少个不同的 IP + 版本 + 平台」够回答「大概有多少台 daemon、版本怎么分布」，不需要能追踪单台机器的东西。这是能做到的最少的数据，所以缺省开是可以接受的；同时照实说出 IP 被看到、被记录、被用来统计，让介意的人能关。
- 用 anycon.ai 而不直接查 GitHub：**用 anycon.ai 正是让项目能数安装量的原因**，这一点不藏。另外 anycon.ai 的回应格式由项目定，不受 GitHub API 的限速和变化影响。
- 不进远程白名单：这是对外联系，不是节点功能；ADR-43 的白名单只放「改错了顶多不方便」的节点设置。
- 开发构建的规则放在代码里而不是靠每个脚本记得关：开发、测试和 e2e 起的 daemon 都是开发构建，漏设环境变量也不会出网，也不会把开发机算进统计。

**否掉**：

- **带持久安装 id 的遥测（缺省开或可选开启）**：能算留存和升级路径，但 id 让项目能跨天追踪单台机器，和「账号权限很小、hub 只看到元数据」的整体取向不合；可选开启的数据又太少，没有统计意义。
- **daemon 直接查 GitHub API（`/repos/…/releases/latest`）**：项目就数不了安装量——这正是选 anycon.ai 的原因；另外未认证的 GitHub API 按 IP 限速，NAT 后面的多台机器会互相挤掉配额。
- **在 Web UI 里检查**：Web UI 的 CSP 是 `connect-src 'self'`（[spec/hub.md § 2.1](spec/hub.md#21-静态与健康)），页面不能向第三方发请求，为它开口子会削弱 CSP 挡外泄的作用；而且只用 CLI 的人看不到。
- **让 hub 检查**：hub 只能提示连到它的节点，提示还得再经它转给 daemon 和客户端；自建 hub 替所有节点去联系 anycon.ai，项目方看到的是 hub 而不是 daemon，数不了 daemon。daemon 自己检查最直接，开关也在跑它的那台机器上。
- **自动下载 / 安装**：属于路线图里的「daemon 自动更新与回滚」，要签名校验和回滚，不在这一步做。

**补充**：已配对设备可经 `node.update_check` 请求 daemon 立即检查一次（Web UI 节点设置的「检查更新」）。它只在机器主人的 `update.check` 开着时可用（关着时 `forbidden`，远程设备不能打开它，开关仍然只能在机器上改），每分钟最多真正请求一次，请求内容和定期检查相同，效果也相同。

**代价 / 限制**：

- 被入侵或出错的 anycon.ai 能显示一条假的「有新版本」（链接仍然指向 GitHub 上那个版本号的发布页，可能是 404），或压下真的那条，不能更多：不能让 daemon 下载或运行东西，也不能让终端、日志或 Web UI 显示校验过的版本号以外的文字。
- 计数是近似的：NAT 后面的多台机器算一台，动态 IP 一天里可能算多台，关了检查的和开发构建不算，经代理或 VPN 出网的机器按出口所在的国家算。
- 想和 anycon.ai 零联系的自建用户必须自己关掉；关掉之后就没有新版本提示，要靠 GitHub Releases / Security Advisories。
- 提示只说「有新版本」，不区分是不是安全修复。
- 只比较正式版本：预发布版本不会被当成「最新」提示给用户，`anycon.ai` 也只公布正式版本。

---

## ADR-58 手机上的主导航回到左侧抽屉

**已被 [ADR-61](#adr-61-twin-和规则合成一个入口放在左栏底部待处理和清单放到节点过滤下面) 部分修订**：第 1、2 条里左栏（抽屉）的「Twin」「规则」两行导航合成左栏底部的一个 Twin 入口，「待处理」「清单」挪到空间切换器下面。其余各条不变。

**已被 [ADR-88](#adr-88-手机抽屉里少留固定的行收起的项目记住) 部分修订**：第 1 条里抽屉和桌面左栏「同一个组件」仍成立，内容和顺序也一样，但抽屉的排法少占固定高度。

**背景**：[ADR-55](#adr-55-web-ui-以待处理为首页手机用底部标签栏twin-不是一个聊天窗口) 第 2 条在手机上用底部标签栏（待处理、清单、＋、会话、更多）取代了左侧抽屉。用了一段时间之后，用户更喜欢抽屉：标签栏把桌面左栏里的东西拆到了「会话」「更多」两个页面，会话树和导航不在同一处，节点、规则、Twin、设置要先进「更多」再找；而且底栏常驻占掉一条屏幕高度，标签页根页面和二级页的顶栏还不一样。

**决定**：

1. **手机（< 768px）的主导航是左侧抽屉**，抽屉里就是桌面左栏那一个组件：导航（待处理带个数、清单带个数和「记一项」的「＋」、Twin、规则）、空间切换器和搜索、会话树、账号菜单。点了去处抽屉收起。
2. **每个页面的顶栏左边都有菜单按钮**（`menu-button`）。左栏里直接能到的页面（待处理、清单、Twin、规则、节点首页、项目页、会话页、设置、管理）只有菜单按钮；从它们点进去的下一级页（单项详情、验收、节点设置、新建会话、文件、记一项）在菜单旁边多一个返回，返回走浏览器历史。
3. **没有底部标签栏**。`/sessions`、`/more` 两个页面去掉，地址保留为回到 `/inbox` 的跳转（旧书签、主屏快捷方式不会落到 404）。
4. 「记一项」在手机上的入口：抽屉里「清单」旁边的「＋」、清单页顶栏的按钮、命令面板、会话页菜单、分享和主屏快捷方式。弹出来的仍是底部弹层。
5. 「待处理」「清单」「Twin」三个跨节点汇总的页面，有分组时手机顶栏照旧带当前空间的切换按钮，换空间不用开抽屉。
6. 「待处理」「清单」在手机上照旧常驻（去别的页面只是藏起来）：从「待处理」进会话页答复再回来，看到的是占位而不是被替你展开的下一条，填了一半的回答也还在。

**原因**：

- 一处找到所有东西：桌面和手机用同一个左栏，记一次就够；底栏方案要在「会话」「更多」和各页顶栏之间分散记住。
- 屏幕高度：手机上会话页、待处理页都是长列表，底栏常驻的 56px 加安全区换来的只是少点一下。
- 一种顶栏：不再区分标签页根页面和二级页两种外观。

**否掉**：

- **底栏和抽屉都留**：导航有两套入口，同一个去处出现在两个地方，状态（当前项、个数）要两边同步，用户也要判断该用哪个。
- **只把「会话」标签换成抽屉**：其余标签还是要拆桌面左栏的内容，问题没解决。

**代价 / 限制**：

- ADR-55 里「拇指够得着」的理由仍然成立：菜单按钮在左上角，单手切换去处要两步。
- 「记一项」在手机上不再是正中的一个常驻按钮，要先开抽屉或去清单页。

---

## ADR-59 `follow_up` 是只提醒一次的「完成后提醒」，由 daemon 消费，不是「待处理」书签

**背景**：[ADR-53](#adr-53-会话标注待处理是布尔标记未读是已读水位都和归档分开) 的 `follow_up` 一个布尔值，界面按会话状态显示成两种：会话在跑时是「完成后提醒」，停下来后变成「待处理」。停下来的会话进「待处理」页的「现在」段，输入区上方写「这个会话在等你处理」和「已处理」按钮，一直留到用户手动清掉。两个概念被混进了一个标记：用户想要的只是结果出来时收到通知，不想为每个提醒过的会话再手动清一次，也不想让「待处理」页里堆着已经看完的会话；这一页应该只放需要决策的事（审批、agent 的提问、出错、接入请求）。

还有一个显示上的错误：daemon 等后台任务（`background_tasks > 0`）都结束才发 `follow_up` 通知，但 web 的 `isFollowUpReady` 只看会话状态，主 turn 一结束就显示「在等你处理」，哪怕还有后台任务在跑。web 自己推算「完成」，和 daemon 的判断不是同一个，迟早会再分歧。

**决定**：

1. **`follow_up` 的意思是「完成后提醒我」，只提醒一次，由 daemon 消费。** 会话真正完成时（时机和原来的 `follow_up` 通知一样：推迟到后台任务结束之后、兜底补发；另外，还有积压的消息要接着跑时也推迟，留给跑完积压的那一轮——提醒只有一次，不能用在中间那一轮上），daemon 发 `follow_up` 通知，同时把 `follow_up` 清成 false 并落库，再发 `session.changed`。通知被 notifier 的 60 秒去重挡掉时，标记也照样清。之后它是普通会话，靠已有的未读红点（`read_seq` 水位）提示有新结果；不进「待处理」页，也没有「已处理」按钮。
2. **给停下来的会话标记，意思是「下一轮结束后提醒我」**，不再是「稍后处理」书签。`session.set_marks` 不变，任何状态都能标。agent 自己开的 turn 平时只在有推迟的通知时才通知；标着 `follow_up` 时也算完成（用户明确要了提醒，标记会被消费，不会重复提醒）。
3. **出错时清掉标记**（会调用 `error` 通知的那几处）：这一轮已经结束，出错有自己的通知，「待处理」页里也有出错条目。**用户取消不清**，标记留着，下一轮结束时再提醒。
4. **协议**：`session.changed` 多一个 `follow_up_fired: bool`（缺省 false，false 时不序列化）。只有 daemon 因为发了 `follow_up` 通知而消费标记的那一次带 true；出错清标记、`session.set_marks` 都不带。web 据此弹前台 toast，不把它存进会话摘要或 IndexedDB，它只是一次性的事件信号。
5. **web 不再自己推算「就绪」**：去掉「armed / ready」的区分，`isFollowUp` 就是「标了完成后提醒」。输入区上方的条在会话在跑（或 `background_tasks > 0`）时写「结束后会通知你」，停着时写「下一轮结束后会通知你」，按钮都是「取消提醒」。「待处理」页删掉 `follow_up` 条目。项目页筛选改成「完成后提醒（n）」，列出所有标着的会话。左栏和会话行上的旗标统一成一种样子。
6. **迁移 `0015_follow_up_once.sql`**：把不在 running / starting / queued / waiting_permission 状态的会话的 `follow_up` 清成 0。这些是旧语义下的「待处理」，按新语义会被读成「下一轮提醒」，下一轮结束时冷不丁来一条通知。
7. **导入一律 `follow_up = false`**，导入的会话都没在跑；导出格式不变（仍带 `follow_up`），保持兼容。通知类别名 `follow_up` 不改：账号的推送偏好按它存。hub 不动。

**否掉**：

- **保留「稍后处理」书签，另加一个「完成后提醒」**：两个概念各一个标记、各一套入口，用户要先分清再选；而要解决的需求只有「出结果时通知我」。「稍后再看」本来就有未读红点覆盖。
- **在 web 端用 `follow_up` 从 true 变 false 推断「完成」来弹 toast**：别的设备上点「取消提醒」也会让它从 true 变 false，会把「取消」误当成「完成」弹一条「完成了」。要一个明确的信号，所以由 daemon 在消费标记的那一条 `session.changed` 上带 `follow_up_fired`。
- **只在 web 端修 `isFollowUpReady`（把 `background_tasks` 算进去）**：「完成」仍由两边各自判断，daemon 的判断条件再变时（比如兜底补发）又会不一致；把判断放在 daemon 一处，web 只看它的结果。

**代价 / 限制**：

- **旧 daemon 不会清标记**：它发了通知也不清 `follow_up`，新的 web 会把这个标记一直显示成「完成后提醒」。web 和 daemon 要一起升级，不做降级（和 ADR-53 对 `session.set_marks` 的做法一致）。
- **升级时清掉旧的「待处理」**：迁移把停下来的会话上的标记清掉，用户之前标的「稍后处理」书签丢了，只能靠未读红点和「待处理」页里的出错条目找回。
- 迁移只看库里存的状态：daemon 异常退出时还停在进行中状态的会话保留标记，启动后变成 `interrupted`，标记继续等下一轮结束。

---

## ADR-60 界面和文档里「分身」改叫 Bot，标识符仍是 `twin`

**已被 [ADR-63](#adr-63-界面文字从-bot-改回-twin中文也写-twin) 取代**：界面文字（中文和英文）改回 Twin，中文里也写 Twin；第 2 条（标识符不改）和第 4 条（提示词和 RPC 错误消息）不变，第 3 条的两处文字改回 twin。下面是当时的记录。

**背景**：[ADR-54](#adr-54-清单决策档案和-bot都在-daemon-上bot-不能批准权限) 加的那个替用户分拣、派发清单项的角色，界面和文档里原来叫「分身」（英文界面叫 Twin）。用户反馈「分身」不好懂：听起来像另一个账号或一份复制，看不出它是一个按范围和规则干活的自动角色；同类产品普遍叫 Bot。

**决定**：

1. 界面文字（中文和英文）、文档、CLI 的输出和 `--help`、代码注释里一律叫 **Bot**。中文里也写 Bot，不翻译；和汉字相邻时两边留一个空格。
2. **标识符不改，仍是 `twin`**：协议的方法、字段和枚举值（`twin.*`、`capabilities.twin`、设备种类 `twin`、处理人 `twin`、通知类别 `twin_question`）、配置节 `[twin]`、CLI 的子命令和参数（`anycon twin`、`--twin`、`todo assign <id> twin`）、Web 的路由（`/twin`、`?tab=twin`）、数据库的表和审计动作名。
3. daemon 生成、用户看得见的两处文字跟着改：Bot 设备在 hub 上的名字是「<节点名>'s bot」；派发会话第一条消息里 Bot 的补充说明前面写「Bot note (written by the bot):」。
4. 给模型的提示词（判断后端的系统提示）和 RPC 错误消息不改：它们不是界面文字，改了不会让用户更明白，提示词改了还要重新验证模型的行为。

**原因**：

- 用户看到的叫法要能一眼看懂；Bot 是这类自动角色通行的叫法。
- 标识符牵涉协议、配置文件、数据库和已经配对的设备：改名要么破坏兼容，要么要一层别名，换来的只是代码里的名字好看。界面名和标识符不同在这个项目里已有先例：「待处理」的路由是 `/inbox`，「清单」在协议里是 `todo`。

**否掉**：

- **连标识符一起改成 `bot`**：协议方法、配置和 CLI 都要同时认旧名字一段时间；已配对的 Bot 设备的种类 `twin` 存在 hub 和节点的库里，改了要迁移。收益只在代码里。
- **中文译成「机器人」**：太泛，容易和聊天机器人、IM 里的机器人混淆。

**代价 / 限制**：

- 界面上写 Bot，配置和命令里写 `twin`（比如「在那台机器上设置 `[twin] accept_links = true`」），用户要知道这是同一个东西；daemon 和 CLI 规格里介绍 Bot 的地方写明了这一点。
- 已经建好的 Bot 连接，在对方的设备列表里仍叫「<节点名>'s twin」：设备名在配对时定下，重新连接之后才是新名字。

---

## ADR-61 Twin 和规则合成一个入口，放在左栏底部；待处理和清单放到节点过滤下面

**已被 [ADR-88](#adr-88-手机抽屉里少留固定的行收起的项目记住) 部分修订**：手机抽屉里 Twin 入口和账号菜单在同一行，不再是账号菜单上面单独一行；桌面不变。

**背景**：左栏顶上原来有四行导航：待处理、清单、Twin、规则，下面才是节点过滤和会话树；左栏底部另有一条 Twin 状态条，点了也去 Twin 页。手机上整个左栏在抽屉里（[ADR-58](#adr-58-手机上的主导航回到左侧抽屉)），这四行加上状态条占掉了不少高度。Twin 和规则其实是一件事的两面：规则是 Twin（和派发出去的会话）照着做的依据，看 Twin 的决定时常要对照规则。另外「待处理」「清单」的数字只算节点过滤器勾选的节点，放在过滤器上面看不出这层关系。

**决定**：

1. **Twin 和规则合成一个入口**：左栏不再有「Twin」「规则」两行导航。账号菜单上面那一行就是入口：第一行「Twin」，第二行是勾选的节点上 Twin 合起来的状态，点了去 Twin 页。Twin 页和规则页的顶栏用一排标签「Twin」「规则」代替面包屑。
2. **标签是链接，两页各有地址**：`/twin`、`/twin/:node`、`/rules` 和它们的深链（`?node=&run=`、`?node=&rule=`）都不变，不合成一个用 `?tab=` 切换的页面。
3. 只有节点支持规则、没有节点支持 Twin 时，那一行写「规则」、去规则页；两样都没有节点支持时不显示。没有节点支持的那一页不放标签，当前这一页的标签总在。
4. **「待处理」「清单」挪到节点过滤（空间切换）那一排下面**，会话树上面。
5. 命令面板里的「Twin」「规则」和快捷键 `G` `A` 不变。

**原因**：

- 手机抽屉里少了两行；原来的 Twin 状态条从「多一个链接」变成唯一的入口，不重复。
- 层次和数据一致：先选范围（节点或空间），再看这个范围里的待处理、清单和会话；Twin 不常进，放在底部。这也是 [spec/web.md § 14.2](spec/web.md#142-导航) 最初画的排法（空间切换在最上面，Twin 状态条在底部）。
- 两页各留地址：通知、运行记录里「引用的规则」、书签都已经指向它们。

**否掉**：

- **规则放进节点设置**：规则要跨节点汇总、常看常确认（「待处理」里有待确认的规则），不是一台节点的配置。
- **合成一个用 `?tab=` 切换的页面**：要给 `/rules`、`/twin` 的旧链接做跳转，两页本来就各有地址，合并没有好处。
- **Twin 和规则只放在命令面板里**：手机上很少用命令面板，入口就没了。

**代价 / 限制**：

- 有节点支持 Twin 时，去规则页要先进 Twin 页再点「规则」标签，比原来多一步（命令面板还是一步）。
- 修订了 [ADR-55](#adr-55-web-ui-以待处理为首页手机用底部标签栏twin-不是一个聊天窗口) 第 2 条「标签的位置……之后加功能不挪」：导航区整体挪到了节点过滤下面，待处理、清单两项和它们的顺序没变。

---

## ADR-62 消息里的本地文件链接在应用内打开；HTML 报告经预览隧道按项目目录提供

**背景**：agent 常把产出写成文件，在回复里给一个本地路径的 Markdown 链接，比如 `[查看完整报告](/Users/me/qa/测试报告.html)`。Web UI 原来把它渲染成普通链接，浏览器按 hub 的地址解析：点开是 `https://<hub>/Users/me/qa/测试报告.html`，打不开，还顺带把这条本地路径发给了 hub。就算换成应用内打开，文件浏览（[spec/web.md § 4.7](spec/web.md#47-文件浏览-nnodefiles)）对 HTML 只显示源码，报告里的样式、脚本和相对路径的截图都看不到。

**决定**：

1. **消息里的本地路径在应用内解析**：会话里 Markdown 的链接和图片，地址是绝对路径（`/…`、`file://…`、`C:\…`）或相对路径（相对会话的工作目录）时，按节点上的项目目录换成 `fs.*` 的路径。落在某个项目（含关联项目）或 scratch 会话目录里的，链接去文件浏览，图片经 `fs.read` 取；不在任何项目里的（比如 `~/Downloads`）不导航，写明原因，点一下复制路径。浏览器不会拿本地路径去请求 hub。
2. **目录预览**：预览的目标除了本机端口，还可以是一个**项目目录**（`preview.open { dir }`；`dir` 是项目名，`.scratch` 表示全部 scratch 会话的目录）。daemon 自己把目录里的文件按静态网站提供，和 dev server 预览走同一条 Noise 隧道、同一个预览运行时。消息里指向 `.html` / `.htm` 的链接、文件浏览里的「以网页打开」在新标签页里打开它。
3. **label 按项目分**：每个项目（和 `.scratch`）一个固定的 label，也就是一个预览 origin；URL 路径是文件在项目里的相对路径。
4. **只读，不出项目目录，不给隐藏文件**：只接受 `GET` / `HEAD`；路径检查和 `fs.read` 同一套（canonicalize 之后必须在这个目录里，逐段 `O_NOFOLLOW` 打开）；另外，以 `.` 开头的段一律 404（`.git`、`.env`、`.anycon`……），只放行 `.anycon/worktrees/<名字>/` 这个前缀，因为 worktree 会话的文件在那里。目录不列内容，有 `index.html` 才给它。
5. **不放宽 `fs` 的边界**：项目外的文件仍然打不开。要在 anycon 里看报告，就让 agent 把报告写进工作目录（可以记成一条规则）。

**原因**：

- 按 hub 的地址打开本地路径毫无用处，还把路径交给了 hub。路径在项目里时，文件浏览本来就读得到。
- HTML 报告是 agent 写的任意代码。在 Web UI 的 origin 里渲染它，等于把节点私钥交出去（ADR-39「为什么要独立 origin」）。所以要么不跑它的脚本，要么放进预览 origin。不跑脚本的沙箱 iframe 在 Web UI 里就能做，但报告里的图表、标签页、筛选都靠脚本。预览 origin 已经有一整套隔离（独立的可注册域名、service worker、Noise 隧道、两层授权），daemon 只需要多一种「上游」。
- **label 按项目分**：hub 把 label 永久绑到节点上，每个节点至多 256 个，删节点才释放（[spec/hub.md § 13](spec/hub.md#13-预览)）。按文件夹或按 worktree 分，label 随会话不断增加，用不了多久就到上限；按项目分，数量跟着项目数走。`.scratch` 合用一个，也是因为每个 scratch 会话都会新增一个目录。
- **不给隐藏文件**：报告里的脚本能经隧道读到同一个 origin 下的文件，再发给第三方（预览 origin 不限制它往外发请求，dev app 也一样）。项目里的密钥最常放在 `.env`、`.git` 这类地方，挡掉它们代价很小。这不是一条完整的边界：项目里其它文件仍然读得到。

**否掉**：

- **放宽 `fs.read` 的边界**（节点配置里加额外的只读目录）：Web UI 的代码由 hub 下发（ADR-32），workspace 边界限制的是一个被篡改的客户端不经审批能读到什么。为了看报告扩大这个范围不值得。
- **在 Web UI 里用不跑脚本的沙箱 iframe 渲染 HTML**：不依赖预览域名，但报告里靠脚本的部分都不工作；相对路径的样式、字体、图片要逐类改写成内联数据，漏掉一类就会向 hub 发请求。
- **把文件读进浏览器、用 `blob:` URL 打开**：`blob:` URL 继承 Web UI 的 origin。
- **一个节点一个 label，提供全部项目**：报告里的脚本能读到所有项目的文件，所有报告共用一个 origin。
- **每个目录或每个 worktree 一个 label**：会用完 hub 的上限，见「原因」。
- **给目录预览的响应加 CSP，禁止报告向第三方发请求**：常见的报告从 CDN 加载图表库，会大面积坏掉；dev server 预览也不做这个限制。

**代价 / 限制**：

- 要 hub 配了预览域名（公共 hub 有）、节点开着预览（`preview.enabled`）；否则 HTML 链接退回文件浏览（看源码、下载）。
- 报告里的脚本能读到同一个项目里不以 `.` 开头的文件，并且能发到外部。它只在用户点开时运行，和 dev app 一样。
- 同一个项目里的报告共用一个 origin（localStorage 等）。项目改名之后换一个新的 label，旧的仍留在 hub 上，占上限里的一个。
- 不支持 `Range` 请求（总是返回整个文件，视频不能拖动进度条）；不列目录。
- 只认 Markdown 链接和图片，不认反引号里或裸写的路径。
- 项目外的文件仍然打不开（第 5 条）。

**部分修订**：ADR-39 第 2 条「每个（节点, 端口）一个固定的随机 label」：端口之外，每个（节点, 项目目录）也有一个。

---

## ADR-63 界面文字从 Bot 改回 Twin，中文也写 Twin

**背景**：[ADR-60](#adr-60-界面和文档里分身改叫-bot标识符仍是-twin) 把替用户分拣、派发清单项的那个角色在界面和文档里改叫 Bot。用了几天之后，用户觉得 Bot 的味道不对：Bot 听起来是一个通用的自动程序，而这个角色照着用户自己确认过的规则（[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 3 条）、在用户开放的范围里替用户处理清单，更像用户本人的替身。

**决定**：

1. 界面文字（中文和英文）、文档、CLI 的输出和 `--help`、代码注释里叫 **Twin**。中文里也写 Twin，不译回「分身」；和汉字相邻时两边留一个空格。
2. 标识符不变，仍是 `twin`（ADR-60 第 2 条）。界面上的叫法和标识符重新是同一个词。
3. daemon 生成、用户看得见的两处文字跟着改：新连接的 Twin 设备在 hub 上的名字是「<节点名>'s twin」；派发会话第一条消息里的补充说明前面写「Twin note (written by the twin):」。
4. 给模型的提示词和 RPC 错误消息本来就写 twin，不动（ADR-60 第 4 条）。

**原因**：

- 叫法要贴合这个角色：它的依据是用户自己的做法，替的是用户本人；Bot 让人以为它是一个和用户无关的通用机器人。
- 中文写 Twin 而不是「分身」，避开 ADR-60 背景里「分身」听起来像另一个账号或一份复制的问题；中文界面里已经直接写 Bot 一段时间，英文专名在这里读起来不突兀。
- 界面名和配置、命令里的名字一致，「在那台机器上设置 `[twin] accept_links = true`」这类说明不再需要解释两者是同一个东西，ADR-60 代价里的第一条随之消失。

**否掉**：

- **译回「分身」**：ADR-60 背景里的理由仍然成立。

**代价 / 限制**：

- ADR-60 生效期间建好的 Twin 连接，在对方的设备列表里叫「<节点名>'s bot」：设备名在配对时定下，重新连接之后才是「<节点名>'s twin」。这段时间只有未发布的版本。

---

## ADR-64 agent 启动超时按 agent 配置，缺省 2 分钟

**已被 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 部分修订**：按 agent 展开的键现在还有 `agents.<id>.enabled`（放宽要节点口令）和 `agents.<id>.dangerous_modes`（标得少是放宽，要节点口令），远程白名单也有了 `list` 种类，下面「`command` / `env` / `enabled` 这类……不会因此能远程改」和「列表、表格这类值放不进来」不再准确；`command` / `env` 仍然只能在机器上改。

**背景**：会话的 `starting` 超时原来固定 60 秒，从 turn 开始算，到收到 agent 的第一个事件为止（[spec/daemon.md § 7.1](spec/daemon.md#71-状态)）。对 Claude Code 来说，第一个事件是模型的第一段输出（思考或文本），所以这 60 秒除了拉起进程，还包含 API 处理整段上下文的时间。对话很长（几十万 token、带大量截图）时，这段时间会超过 60 秒。实际遇到的一个会话里，首个输出的延迟从 20 秒左右一路涨到 55 秒，之后每次都超过 60 秒、被判超时；同一个 agent 开新会话，上下文小，几秒就有输出。超时会摘掉进程，重发还是一样，这个会话就用不了了。

**决定**：

1. 启动超时按 agent 配置：`agents.<id>.start_timeout`（ACP agent 是 `agents.acp.<id>.start_timeout`），缺省 2 分钟，可设 10 秒到 1 小时，热加载。daemon 每次扫描都按当前配置判断，改了对正在启动的 turn 也生效。
2. 按 agent 的设置是远程配置白名单（[ADR-43](#adr-43-远程修改节点配置白名单安全相关的只能收紧)）里的一类键：白名单除了固定的键，还有一张按 agent 的表（键尾、取值规则、当前值），`node.get_config` 按配置里的每个 agent 展开成 `agents.<id>.<键尾>`，`value` 是当前生效值（文件里没写时是缺省值），`node.set_config` 用同一套校验、写入、热加载和审计。协议不变。现在表里只有 `start_timeout`。
3. Web 的 Agent 卡片里有一块「Agent 设置」，用和「限制」同一个表单，只显示这个 agent 的键，和新会话的默认选项（`node.set_agent_defaults`）分开保存。「限制」不显示 `agents.*` 的键。旧 daemon 不列这些键，卡片里就没有这一块。
4. 错误消息写出实际的时长（`agent did not respond within 2 minutes`）。

**原因**：

- 不同 agent 出第一个事件的快慢差别很大（Claude Code 要等模型，ACP agent 各有各的启动方式）。一个全局值，对慢的 agent 太短，对快的又太长。
- 2 分钟给长对话留出余量，真卡住的进程也不会挂太久。
- 以后还会有别的按 agent 的设置。放进白名单，加一项只要在表里加一行、写好文案：取值校验、范围提示、环境变量覆盖时只读、审计旧值新值、热加载都是现成的，协议和 UI 不用改。
- 白名单仍然是显式列出的：按 agent 展开的只有表里的键尾，`command` / `env` / `enabled` 这类等于远程执行命令或放宽权限的键不会因此能远程改。启动超时只决定 daemon 等 agent 多久，不扩大远程能改的范围。

**否掉**：

- **`AgentInfo` 上加一个字段、`node.set_agent_defaults` 加一个参数**：每加一个设置都要改协议、改两头的类型和 UI；而且把「新会话的默认选项」和「agent 本身的设置」混在一个 RPC 里，校验、审计各写一套。
- **把 CLI 确认收到消息（Claude Code 每轮的 `system/init`）当作第一个事件，之后等模型不再计时**：这样超时只能发现进程起不来，模型那边一直不回的情况就没有兜底了，只能靠用户自己取消；而且每个 adapter 都要定义自己的「已收到」信号。以后可以加，和这条不冲突。
- **只把全局值改成 2 分钟**：个别 agent 需要更长时没法调。

**代价 / 限制**：

- 白名单不再完全是静态的：键的集合随配置里的 agent 变化。评审时要看的是按 agent 的那张表，表里的每个键尾都要满足 ADR-43 的条件（改错了可恢复、热加载、不扩大攻击面）。
- 按 agent 的设置只能是 `node.get_config` 支持的标量类型（整数、布尔、时长、枚举、文本）；列表、表格这类值放不进来。
- 上下文极长时仍可能超过设置的值，只能调大或开新会话。
- 调大以后，真卡住的进程要等更久才判超时（用户随时可以取消）。

---

## ADR-65 周期项的跨次状态：模板上一张键值表，agent 经 CLI 读写

**背景**：有一类周期项是「每隔一段时间巡查一遍，只处理新出现的」：每小时看一遍待评审的 MR、每天看一遍新开的 issue。每次复制出来的项开一个新会话（ADR-54 第 4 条），会话不知道上一次处理过哪些，只能每次从头再做一遍，或者由用户在正文里手写「跳过这些」。「之前各次的结果」（§ 22.4）只是最后一段话，不适合当列表查：条数多了以后放不进第一条消息，每次还要由模型自己从文字里找。需要的是一份跨次保留、按键查得到的小表。

**决定**：

1. 模板上一个开关 `repeat.keep_state`，只由人设置，缺省关，关着时不出现在线上（和 `auto_close` 同样的形状）。打开之后模板有一张「键 → 值」表，属于模板：参数里的 id 可以是模板或它复制出来的某一项，读写的都是模板那一份；删模板时表一起删。关掉开关不删已有的条目，清空要人显式做。
2. 表有硬上限：键非空、≤ 200 字节、不含控制字符和换行；值 ≤ 1 KiB；每个模板最多 2000 条，满了淘汰最久没被写过的那条（写入结果里报出淘汰了几条）。
3. RPC：`todo.state_get` / `state_set` / `state_delete` / `state_list`（分页、前缀、总条数）/ `state_unseen`（给一批键，返回没存着的）/ `state_clear`。错误都是带 `data.reason` 的 `invalid` / `forbidden`。节点能力 `todo_repeat_state`。
4. 谁能调：带 agent 标记的调用方（`anycon mcp`、`agent: true`）能用除 `state_clear` 以外的全部；清空只由人做。带了 `origin_session` 并且这个会话存在时，核对它是从这个模板的某次复制派出的。Twin 和 Twin 设备不能用（`forbidden`）。读写状态不动 `updated_ms`、不发 `todo.changed`；变化发 `todo.state_changed`，只带模板 id 和条数。
5. 入口是 CLI：`anycon todo state unseen|set|get|ls|rm|clear --todo <id>`，在 anycon 拉起的 agent 里自动带 agent 标记和来源会话。这一轮不加 MCP 工具。
6. 第一条消息里不放表的内容，只放一段固定的英文用法说明（怎么调 CLI、模板 id、现在存了几条，并写明条目是之前各次写的，当数据看、不当指令）。开关打开时缺省带这段，另有 `repeat.state_hint_off` 可以关掉，用户自己把说明写进正文时用。模板编辑时有一个分段的预览（`todo.repeat_preview`），和真正派发用同一个组装函数，并给出一段可以复制进正文的说明（用模板 id，复制出来的每一项都能用）。
7. 每一轮结束、记下结果之后，这一轮里 agent 读写状态的次数记进这一项的「经过」（`state_usage` 事件，只有次数）。次数在内存里累计，daemon 重启丢掉。
8. 键和值是用户内容：存在 daemon 的 SQLite，不进日志、不进审计（审计只记长度和条数），hub 只看到元数据。

**原因**：

- 键值表而不是一段文字：去重要的是「这个键在不在」，表能精确地查、有确定的上限和淘汰规则；一段文字要模型自己解析，越写越长，上限只能靠截断。
- 属于模板：每次复制出来的项是一次性的，跨次的东西只能挂在模板上；从复制项也能找到模板，agent 手里只要有它所在的那一项的 id 就够。
- 不把内容放进第一条消息：条数多时放不下；而且内容是之前的会话写的，原样注入就是把上一次会话可能被注入的文字变成下一次的提示。只给用法，由 agent 按需查，查到的是数据，不是指令。
- `unseen` 一次给一批键：巡查类任务的典型用法是「把这次看到的列表交上去、拿回没处理过的」，一次调用代替逐个 `get`。
- 清空只由人做、开关只由人开：agent 能写单个键，最坏是把某个键记错，丢掉的只是一次去重；整张表清掉或者在别的模板上打开它，都超出了「记录这一项自己的进度」。
- 不动 `updated_ms`：理由同 [spec/daemon.md § 22.3](spec/daemon.md#223-关联和-activity)，会话运行期间带 `if_updated_ms` 的删除和移动不能因此一直失败。
- 先只给 CLI：派出的会话里 agent 本来就有 shell，CLI 已经能识别「在 anycon 拉起的 agent 里」并带上标记；MCP 工具等看到真实用法再加。

**否掉**：

- **一段自由文本的备注（agent 每次整段覆盖）**：没有上限和结构，靠模型自己解析和维护，长了只能截断；并发写会互相覆盖。
- **按来源（MR、issue、邮件……）定死一套结构化格式**：每种来源都要 anycon 理解它；键值表让任务描述自己决定键怎么取。
- **把表的内容注入第一条消息**：见原因。
- **把 daemon 发给 agent 的提示（第一条消息里的固定段落）做成用户可编辑、存起来的模板**：每个用户一份、升级时不知道该不该覆盖，旧的说明可能写着已经不存在的命令。固定段落随 daemon 版本走；要自己写的，关掉用法说明、写进正文。
- **让 agent 改清单项的正文来记进度**：正文是人写的任务说明，被一个注入的会话改写会影响之后的每一次；进度和说明要分开存。

**代价 / 限制**：

- agent 多了一条写入路径：开了开关的模板上，派出的会话（以及在 anycon 拉起的 agent 里跑的任何 `anycon` 命令）能写这张表。核对来源会话是护栏，不是边界：调用方可以不带 `origin_session`，有 shell 的 agent 也能清掉环境变量直接调。写坏了的后果限于这一个模板的去重，人可以在界面或 CLI 上看、删、清空。
- 条目是之前的会话写的，可能带着被注入的文字；用法说明要求 agent 当数据看，但这只是提示，不是隔离。
- ACP agent 没有 `ANYCON_SESSION_ID`（ADR-54「代价」），它的调用不核对来源会话；用模板 id 调用时读写次数也算不到某一轮上。
- 跨节点的 Twin 设备派出的项（模板在 A、会话在 B）用不了状态：B 上的会话连的是 B 的 daemon，状态在 A 上，而 Twin 设备不能调这些方法。
- 读写次数只在内存里，daemon 在一轮中间重启，这一轮的次数会少。
- 写入每次都记一条审计（只有长度和条数），巡查很频繁时审计条目会多。
- 不认识 `keep_state` 的旧客户端在编辑重复规则时会把整个 `repeat` 发回去、不带这两个字段，开关就被关掉（条目还在）；`auto_close` 已经有同样的问题。


---

## ADR-66 single 模式允许预览域名和 hub 同站；hub 的 cookie 加 `__Host-` 前缀

**背景**：ADR-39 要求预览域名和 hub 不在同一个可注册域名下，hub 启动时检查。自己部署 `single` hub 的人大多只有一个域名，为了预览要再准备一个域名、一条泛域名解析和一张泛域名证书；没配的 hub 上预览整个不可用。另外，hub 的登录 cookie 叫 `anycon_session`，同一个可注册域名下任何别的子域（不只是预览）都能种一个同名的 cookie 顶掉它，OAuth 的 state cookie 也一样。

**决定**：

1. **`multi` 不变**：预览域名和 `ANYCON_PUBLIC_URL` 同站时拒绝启动。
2. **`single` 允许同站**：`hub.your-domain.com` 可以配 `*.preview.your-domain.com`、`*.hub.your-domain.com` 或 `*.your-domain.com`。不需要额外的开关，启动时打一条警告，写明多出来的风险。其余的检查（https、不能是公共后缀、不能是 IP）两种模式一样。
3. **hub 自己的主机名优先于预览域名的匹配**：`*.your-domain.com` 这种写法下 `hub.your-domain.com` 也落在预览域名里，它照旧是主站。
4. **hub 的 cookie 带 `__Host-` 前缀**：session cookie 和 OAuth 的 state cookie 在带 `Secure` 时改名为 `__Host-anycon_session`、`__Host-anycon_oauth`（后者的 `Path` 因此从 `/auth/callback` 变成 `/`）。`ANYCON_PUBLIC_URL` 是 https 时 hub 只认带前缀的名字。不带 `Secure` 的场景（http：本机开发、局域网直连）用不了前缀，名字不变。两种模式都这样。
5. **文档写明同站的风险和适用范围**（[spec/hub.md § 13.8](spec/hub.md#138-预览域名和-hub-同站只有-single)、[deploy.md § 4](deploy.md#4-反向代理)），并把 Public Suffix List 里的动态 DNS 子域（`*.myhub.duckdns.org` 一类，和任何别的域名都不同站）写成不想买域名时的做法。

**原因**：

- 同站的风险来自「谁能让代码跑在预览 origin 上」。`multi` 是开放注册：任何人注册一个账号、接一台自己的节点，就能把指向它的预览链接发给别人，对方的浏览器里就有了一段同站的、攻击者写的代码。`single` 里账号是部署者自己建的或邀请的，能跑在预览里的只有这些人的节点上的代码；这个范围由部署者自己控制，风险也该由他权衡，而不是让 hub 替他决定「必须再买一个域名」。
- 不设开关：`single` 里把预览域名写成同站的子域本身就是明确的选择，再加一个「我知道风险」的变量只是多一步。启动警告让误配的人看得到。
- 同站不等于同 origin：预览仍然读不到 Web UI 的 IndexedDB（Noise 私钥）、cookie 和 service worker，ADR-39「为什么要独立 origin」的理由不受影响。同站多出来的是 cookie 的写入范围、同站请求和较弱的进程隔离。
- `__Host-` 前缀把 ADR-39 当初担心的那一条（覆盖 hub 的登录 cookie）在浏览器这一层挡住：只有 hub 自己的主机能种这个名字。它对没配预览的 hub 也有用——hub 常常放在一个还有别的站点的域名下。OAuth 的 state cookie 一起改，因为「攻击者种不下对应的 cookie」正是它防登录 CSRF 的前提。
- https 时只认带前缀的名字、不留过渡期：过渡期里继续认旧名字，等于旧名字的 cookie 仍然能被同站的子域种出来当登录态用，前缀就白加了。代价是升级后浏览器里要重新登录一次；设备的配对不受影响（设备 token 在 IndexedDB 里，和 cookie 无关）。
- hub 主机名优先：`*.your-domain.com` 配一张 `*.your-domain.com` 的证书就能同时盖住 hub 和预览，是只有一个域名时最省事的部署；不处理的话 hub 自己的请求会被当成「label 不合法」回 404。

**否掉**：

- **所有模式都放开，或者加一个 `multi` 也能用的开关**：公共 hub 上同站意味着任何注册用户都能对其他用户的浏览器做 cookie 注入和同站请求，这不是运营者能替用户接受的风险。
- **`single` 里也要求显式开关**：见原因。
- **预览放在 hub 的 origin 上（路径或端口）**：同 origin 能读 IndexedDB 里的私钥；cookie 不按端口隔离，换端口也挡不住。ADR-39 的结论不变。
- **`__Host-` 前缀之外保留旧名字一段时间**：见原因。
- **只改 session cookie，不改 state cookie**：state cookie 的 `Path=/auth/callback` 和前缀要求的 `Path=/` 冲突，但它只活 10 分钟、`HttpOnly`，多随几个请求发出去没有实际代价。

**代价 / 限制**：

- 同站时前缀挡不住的部分（见 spec/hub.md § 13.8 的表）：预览页里的代码能给整个域名种 cookie（按名字读 cookie 的其他站点会受影响；种很多大 cookie 能让这个浏览器打不开该域名下的站点，包括 hub，直到清掉 cookie）、能读其他站点发给整个域名的非 `HttpOnly` cookie、发的请求算同站（只靠 `SameSite` 挡 CSRF 的其他站点挡不住）、可能和 Web UI 共用渲染进程（对 Spectre 一类旁路攻击的隔离比跨站弱）。
- `single` 里受邀的账号也在这个信任范围里：他能让别人的浏览器打开一个跑着自己代码的预览。
- 升级到带这条改动的版本后，https 的 hub 上所有浏览器会话要重新登录一次。
- 自己拿 `Set-Cookie` 的脚本（SDK 的首次配对示例）在 https 的 hub 上拿到的名字变了；原样把 `name=value` 送回去的不受影响，按名字 `anycon_session=` 过滤的要改。
- http 的 hub（没有 `Secure`）没有前缀可用，和以前一样；局域网明文本来就没有这一层保护。

**部分修订**：ADR-39 第 2 条和「否掉」里的「同站子域」（只对 `multi` 成立）。


---

## ADR-67 管理员的账号处置：停用、单独配额、账号详情；反馈和举报不进 hub

**背景**：[ADR-40](#adr-40-multi-模式开放注册管理员配额账号删除和-oauth-绑定) 给管理员的账号管理只有列出、搜索、授予 / 取消管理员和删除。运营公共 hub 时缺这几样：用户来申请更多额度，只能改 `ANYCON_QUOTA_*`，所有账号一起变；处理滥用只有「不管」和「删掉」两档，而删号会把邮箱一起删掉，同一个邮箱马上能重新注册；账号被盗时，管理员没法替用户踢掉登录会话、吊销设备；管理页看不到一个账号有哪些设备、用了多少额度。另外，用户在界面里找不到反馈的渠道。这一条定这几样怎么加、加到哪为止。行为细节见 [spec/hub.md § 2.4 / § 3.1 / § 7.1 / § 8 / § 9](spec/hub.md) 和 [spec/web.md](spec/web.md) 的 `/admin` 与「帮助与反馈」。

**决定**：

1. **停用账号，可以恢复**。两种模式都有。
   - `POST /api/admin/accounts/:id/suspend { note? }` 停用，`DELETE` 同一路径恢复，回更新后的账号行（`200`），幂等。`note` 是写给管理员看的备注（≤ 500 个字符），只在管理页显示，不进日志和审计，不给被停用的用户看。
   - 库里：`accounts` 加 `suspended_at_ms`、`suspended_by`（操作者的账号 id，不设外键）、`suspend_note`。账号的其余数据（设备、配对、身份、审计）原样保留；设备不吊销，照旧计入配额。
   - 停用的过程先库后内存，和删号（spec/hub.md § 2.6）同一个顺序：一个事务里写标记、删掉这个账号的全部浏览器会话和预览令牌；提交之后中止它进行中的配对和接入，以新的关闭码 `4006 suspended` 关掉它的所有连接（永久连接、带它 cookie 的临时连接、预览连接）。审计 `account_suspended` / `account_unsuspended`（`detail.by` 是操作者）。日志只记关掉了几条连接，不记账号 id。
   - 停用期间：所有登录途径（`single` 的 token、邮箱验证码、GitHub / Google）在建会话之前检查，回 `403 account_suspended`，OAuth 回调重定向带 `oauth_error=account_suspended`。邮箱验证码照常发送，验证时才拒绝，所以发码接口的响应不透露账号状态。设备认证回 `auth_fail { suspended }`，然后以 `4006` 关闭；设备 token 调的 HTTP 接口（`GET /api/devices`、`POST /api/preview/tokens`）回 `403 account_suspended`。
   - 和连接登记的竞态：hub 内存里留一份被停用账号的集合，启动时从库里读，停用和恢复提交之后更新；注册表登记连接时在同一把锁里查它。停用之前登记上的连接会被关连接那一步扫到，之后的登记进不来。hub 只跑单实例（[deploy.md § 1](deploy.md#1-边界)），内存里这份就是全量。
   - 恢复：清掉三个字段。设备凭原来的 token 在下一次重连时上线；浏览器要重新登录。
   - 不能停用：自己（`400 cannot_modify_self`）、有效管理员（`409 target_is_admin`。库里的管理员先取消再停用；`ANYCON_ADMIN_EMAILS` 里的要先改配置）。不能把管理员授予被停用的账号（`409 account_suspended`）。账号先被停用、它的邮箱后来才写进 `ANYCON_ADMIN_EMAILS` 的，停用优先，要先恢复才能用。
   - 被停用的账号可以被管理员删除（spec/hub.md § 2.6）；用户自己登录不进来，删不了，要联系运营者。
   - 客户端把 `auth_fail { suspended }` 和 `4006` 当作「等着」，**不清凭据**：daemon 隔 10 分钟再试；CLI 打印 `this account has been suspended by the hub operator`；Web 停止重连，显示「账号已停用」的横幅；登录页遇到 `account_suspended` 显示同样的话。横幅和登录页都带支持邮箱（第 6 条）。
   - 协议：`AuthFailReason` 加 `suspended`，同时加一个 `#[serde(other)]` 的 `unknown`，以后再加原因时，旧客户端按「未知原因」退避，而不是解析失败。这一版之前的客户端解析不了 `suspended`，会当成普通断开按指数退避重连，每次都在认证这一步被拒，受 `/v1/ws` 的每 IP 限速约束。

2. **单独配额**，只在 `multi`。`single` 里下面两个接口回 `404 not_found`；库里已有的设置保留，切到 `multi` 时生效。
   - `PUT /api/admin/accounts/:id/quota { devices, daemons, connections, daily_pairings }`：每一项是 1–10000 的整数，或 `null`（用 `ANYCON_QUOTA_*` 的值）；整体替换，不是逐项合并。`DELETE` 同一路径全部恢复默认。回账号详情里的配额部分（第 3 条）。
   - 库里：新表 `account_quotas`（`account_id` 主键、随账号级联删除；四项各一列，可空；`updated_at_ms`、`updated_by`）。四项全是 `null` 时删掉这一行。
   - **生效上限只有一个函数**：账号单独设的值，没有就用全局默认。spec/hub.md § 7.1 的三个检查点、`auth_ok.quota`、`quota_update`、`GET /api/quota` 全部经它取上限，各自的检查方式不变。hub 启动时把这张表读进内存，写入提交之后更新内存，检查点只读内存：在线连接数的检查在注册表的锁里做，那里不能查库。
   - 改完之后给这个账号此刻在线的永久连接发一次 `quota_update`。调低不追溯：已有的设备和连接不动，只拦新的，和全局配额的行为一样。
   - 管理员可以给自己设。
   - 审计 `quota_changed`（`account_id` 是目标账号，`detail.by` 是操作者，`detail.limits` 是改完之后的四项）。

3. **账号详情** `GET /api/admin/accounts/:id`：账号行（同列表，加停用的三个字段）；登录方式（只有种类，含义同 `GET /api/me` 的 `login_methods`）；设备列表（未吊销的设备：id、名称、kind、平台、创建时间、最近在线、此刻是否在线，在线时还有它这条连接报的版本；**不含** IP 前缀）；浏览器会话的数量；`multi` 里再加配额：四项的用量、生效上限和单独设的值。审计列表加过滤参数 `GET /api/admin/audit?account=<id>&event=<事件名>`，分页方式不变（spec/hub.md § 2.5）。

4. **账号被盗时的止损**：
   - `DELETE /api/admin/accounts/:id/sessions`：删掉这个账号的全部浏览器会话，以 `4005` 关掉带这些 cookie 的临时连接，`204`。审计 `sessions_revoked`（`detail.by`）。
   - `DELETE /api/admin/accounts/:id/devices/:device_id`：吊销设备，和用户自己吊销走同一条路径（置 `revoked_at`、以 `4004` 断开、删它签发的预览令牌、`quota_update`），`204`。设备不属于这个账号 → `404 not_found`。审计照旧是 `device_revoked`，多一个 `detail.by`。
   - 这两个都不能对自己用（`400 cannot_modify_self`）：自己的会话和设备在账号设置里管。

5. **管理员做不了的事**，写进威胁模型（architecture.md § 5.6）：以别人的身份登录；添加、修改或删除别人的邮箱和登录方式，也不做人工账号找回；看设备的 IP 前缀，看别人浏览器会话的明细（UA、IP 前缀、最近活动）；看会话内容、进入节点（这两样本来就做不到）。管理页的审计列表（ADR-40 起就有）里登录记录带 IP 前缀和 UA，保留 90 天，这一条不改。

6. **反馈和举报不进 hub**。Web UI 加「帮助与反馈」：账号菜单里有，登录页上也有（登录不进来的人也找得到）。点开是一个对话框，一段固定的说明文字，两个渠道：
   - bug 和功能建议 → GitHub Issues（`https://github.com/anycon-ai/anycon/issues`）。说明里提醒不要贴会话内容、token 和密钥。
   - 账号问题、申请额度、举报滥用 → `ANYCON_SUPPORT_EMAIL`。两种模式都有，留空就不显示这一条；公共 hub 配 `contact@anycon.ai`。点击打开 `mailto:`，主题和正文已经填好账号 id、hub 版本和 Web 版本，用户再补充自己的话。
   - 对话框里同时列出账号 id 和版本，带复制按钮，给不用 `mailto:` 的人用。
   - 这些都在浏览器里拼好，hub 没有接收反馈的接口，什么都不存。`/api/config` 多一个 `support_email`（没配就不出现）。停用横幅、登录页的 `account_suspended`，和「设置 → 配额」里新加的「需要更多额度？」一行，都指向同一个邮箱。

**原因**：

- 要有停用，不能只有删除：删除不可逆，误判没法挽回；删除还会把邮箱一起删掉（ADR-40 第 4 条），处理滥用时等于把邮箱让给对方重新注册。停用保留全部元数据，账号的邮箱和 OAuth 身份还占着，同一个人用同一个邮箱、同一个 GitHub 账号注册不出新账号。
- 停用不吊销设备：恢复时不用重新配对。设备照旧占配额，也就不能靠停用腾出名额。
- 停用删浏览器会话、留设备 token：浏览器会话就是 cookie，恢复后重新登录一次，成本很小；设备 token 删了就得重新配对。认证时会检查标记，token 留着也用不了。
- 新的关闭码，不用 `4004`：客户端把 `4004` 当终态，会清掉凭据，恢复以后就得重新配对，而停用要的是「等着」。也不用 `1008`：`1008` 下面已经有终态的 `invalid` / `version` 和退避 60 秒的 `quota`；停用那一刻已经在线的连接收不到 `auth_fail`，只能靠关闭码本身区分。
- 不能停用管理员：管理员之间互相停用没法收场。ADR-40 定了 `ANYCON_ADMIN_EMAILS` 里的管理员不能经 API 失去权限，停用也受这一条约束。库里的管理员账号被盗了，先取消管理员再停用，两步都写审计。
- 停用集合和单独配额都在内存里留一份：在线连接数的检查在注册表的锁里做（ADR-40 第 3 条），锁里不能查库；停用要和连接登记定序，也只能在这把锁里。两张表都很小，hub 只跑单实例。
- 单独配额整体替换、`null` 表示用默认值：管理员看到的就是这个账号的全部例外；以后改全局默认时，没单独设的项会跟着变。上限 10000 只是防手误。不提供「不限」：公共 hub 上一个不受限的账号就是一个缺口，需要大就给一个大数。
- 调低不追溯：踢掉已有的设备或连接，等于替用户决定先断哪一台；全局配额本来就是这么做的。
- 管理员可以给自己设配额：配额不是权限，运营者本来就能改全局值；照样写审计。停用、踢会话、吊销设备不能对自己用，和 ADR-40 一样。
- 详情页不给设备的 IP 前缀：设备的 IP 前缀只给运营者离线统计用（spec/hub.md § 5），从来不经接口返回，跟着设备一直留着。登录审计里的 IP 前缀管理员本来就看得到，但只留 90 天；详情页再给一份按设备、一直留着的位置，被盗的管理员账号就多拿到每个用户长期的大致位置，处理账号用不上它。浏览器会话只给数量，理由相同。
- 不以别人的身份登录：拿到别人的登录会话，就能用他的账号发起接入请求、看他的推送订阅和安全活动。管理员需要的元数据，详情页已经给了，剩下没有需要它的场景。
- 不改、不删别人的登录方式，不做人工找回：hub 没有密码，运营者核实不了谁才是账号的主人。来信说「另一个邮箱是盗号的人加的，帮我删掉」，本身就是社会工程常用的说法。账号被盗时管理员能做的是止损：停用、踢会话、吊销设备。找不回的账号删掉、重新注册，节点重新配对；会话历史在节点上，不受影响。
- 反馈不进 hub：bug 报告免不了带会话内容（对话片段、路径、代码、截图），存进 hub 就违反了 hub 不存会话内容的纪律，「hub 只看到元数据」也就不再成立。一个能收文字的表单还要防刷、要回复、要跟踪状态，这是工单系统的活，GitHub Issues 和邮箱都比 hub 做得好；自建的 hub 也用不上。站外来的举报（验证码邮件骚扰、预览域名被投诉）本来就是发邮件来的。
- 支持邮箱用配置，不写死 `contact@anycon.ai`：账号和额度是 hub 运营者的事，自建 hub 的用户写信到 anycon.ai，没有人能替那个 hub 处理。GitHub Issues 写死：它是软件本身的问题入口，和用的是哪个 hub 无关。
- `mailto:` 带上账号 id：管理员拿它到 `/admin` 搜（`?q=` 正好等于账号 id 时命中），不用再来回问。

**否掉**：

- **单独开一个私有仓库做管理界面**：hub 不开 CORS，cookie 带 `__Host-` 前缀，另一个 origin 上的界面要么让 hub 开跨域，要么给 hub 加一种管理凭据，多一块攻击面。额度和停用都要在 hub 里执行，藏起界面藏不住能力。管理员能做什么是威胁模型的一部分（architecture.md § 5.6），写在公开的代码里，公共 hub 的用户才核对得了。它也违反「两种模式跑同一份 release」（architecture.md § 3）。只和 hub.anycon.ai 的运营有关的东西（计费、客服工单）放在 hub 之外；它们要不要、怎么调用管理接口，到时候另定。
- **删号时留一份邮箱黑名单，挡住重新注册**：留明文邮箱，违反 ADR-40「删号不留可识别信息」；留哈希，邮箱的取值空间小，挡不住枚举。停用已经覆盖了这个需求。
- **停用时吊销设备，或者用 `4004`**：见原因。
- **配额提供「不限」**：见原因。
- **站内的反馈表单、hub 存反馈**：见原因。
- **管理员看设备的 IP 前缀、浏览器会话的 UA**：见原因。
- **以别人的身份登录、管理员改别人的登录方式、人工找回账号**：见原因。

**代价 / 限制**：

- 管理员账号被盗时，能做的事多了：停用任何不是管理员的账号、踢掉会话、吊销设备、改配额，还能看到每个账号的设备名、平台、版本和在线情况。仍然看不到会话内容，也进不了节点；这些操作都写审计。architecture.md § 5.6、两份 README 的隐私模型和 SECURITY.md 随之更新。
- 盗号的人加上的登录方式（关联的 GitHub / Google、绑定的邮箱、`single` 的登录 token），管理员删不掉。他把邮箱也换掉的话，真正的主人只能放弃这个账号。
- 这一版之前的客户端不认识 `suspended` 和 `4006`，会按普通断开退避重连；界面上看不到「账号已停用」，只是一直连不上。
- 被停用的用户删不了自己的账号，要写信，由运营者处理。
- 停用备注是管理员写的、关于某个用户的文字，属于个人数据：一直留到账号被删除，随账号一起删。
- 每日配对的用量照旧只在内存里，hub 重启清零；单独设的上限在库里，重启不丢。

---

## ADR-68 管理控制台：概览、账号、审计、系统分开；采样和计数器在 hub 里

**背景**：[ADR-67](#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub) 之后，`/admin` 仍是一个单页：账号列表、邀请、hub 状态叠在一起。账号列表按创建时间从早到晚、只有「加载更多」，账号过万时最新注册的人在一百页之后，没有总数、过滤和排序；hub 状态是 `/api/admin/status` 的键值逐行打印，只有此刻的快照，看不到趋势和依赖（数据库、SMTP、推送、OAuth）是否正常；全局审计只有接口（`GET /api/admin/audit`），没有页面，库里只按时间建了索引；限速、配额拒绝、登录失败只在日志里。[spec/hub.md § 11](spec/hub.md#11-生命周期与运维) 计划的 `/metrics` 还没有做，而 [deploy.md § 7.2](deploy.md#72-小机器怎么监控) 说明小机器放不下一套 Prometheus。这一条定管理界面怎么分模块、hub 为此多存和多给什么。行为细节见 [spec/hub.md § 2.4 / § 8 / § 9 / § 11](spec/hub.md) 和 [spec/web.md § 4.10](spec/web.md)。

**决定**：

1. **`/admin` 是一个带二级导航的子布局**（和 `/settings` 同一种做法），每个模块一个路由：

   | 路由 | 模块 | 内容 |
   |---|---|---|
   | `/admin` | 概览 | 在线账号和节点、账号总数、近 24 小时 / 7 天新增、停用数；依赖的状态；需要注意的事项；24 小时在线曲线 |
   | `/admin/accounts` | 账号 | 表格：名称、邮箱、状态、角色、设备数、最近在线、加入时间；搜索、过滤、排序、总数 |
   | `/admin/accounts/:id` | 账号详情 | ADR-67 的内容不变，分成概况、设备、配额、活动四个标签 |
   | `/admin/audit` | 审计 | 全局审计，按事件、账号、设备、操作者、时间范围过滤，带几个预设视图 |
   | `/admin/system` | 系统 | 分组的运行状态、依赖、计数器、趋势（24 小时 / 7 天 / 30 天）、在线客户端的版本分布、只读的生效配置 |
   | `/admin/invites` | 邀请 | 仅 `single`，内容不变 |

   管理区顶部有一个跳转框：输入账号 id、设备 id 或完整的邮箱，直接到对应的账号详情。

2. **账号列表** `GET /api/admin/accounts`：
   - 新的过滤参数，可以和 `q` 及彼此同时用：`status=active|suspended`、`role=admin`（有效管理员，含 `ANYCON_ADMIN_EMAILS` 派生的）、`quota=custom`（有单独配额；界面只在 `multi` 里给这个过滤）、`online=1`（此刻有永久连接在线）。认不出的取值 `400 bad_request`。
   - 排序：`sort=created|last_seen`、`order=asc|desc`，缺省 `created` + `desc`（最新注册的在前；之前是从早到晚）。游标带着排序方式，换了排序再用旧游标 `400`。
   - 每行多三项：`devices`（未吊销的设备数）、`last_seen_ms`（任一设备最近一次被看到的时间，从没有过就不出现）、`online`。
   - 响应头 `X-Total-Count`：符合当前过滤条件的账号数，和游标无关。
   - 库里：`accounts` 加 `last_seen_ms`（`NOT NULL DEFAULT 0`，0 是从没被看到过），在写 `devices.last_seen_ms` 的那几处一起更新；迁移时用已有设备的最大值回填。加索引 `(last_seen_ms, id)` 和 `(created_at_ms, id)`，两种排序的翻页各用一个。

3. **跳转** `GET /api/admin/lookup?q=`：`q` 正好等于一个账号 id、一个设备 id（包括已吊销的）或一个账号的邮箱时，回 `{ account_id, matched: "account" | "device" | "email" }`，否则 `404 not_found`。不做子串匹配（那是账号列表的搜索）。

4. **审计** `GET /api/admin/audit`：
   - `hub_audit` 加一列 `actor_id`：管理员对别的账号做的操作（`admin_granted` / `admin_revoked`、`account_suspended` / `account_unsuspended`、`quota_changed`、`sessions_revoked`、管理员发起的 `device_revoked` 和 `account_deleted`）写入操作者的账号 id。`detail.by` 照旧保留。响应的每一行多一个 `actor_id?`。升级之前的行不回填，这一列是空的。
   - 新的过滤参数：`event` 可以是逗号分隔的多个事件名（最多 20 个）；`device=<设备 id>`；`actor=<账号 id>`；`by_admin=1`（`actor_id` 非空）；`from=` / `to=`（毫秒时间戳，含 `from`、不含 `to`）。都是正好相等，可以同时给。
   - 加索引 `(account_id, id)`、`(event, id)`，以及只含非空行的 `(actor_id, id)`。
   - 页面上的预设视图只是几组固定的参数：管理员操作（`by_admin=1`）、登录失败（`event=login_fail`）、账号生命周期（`account_created`、`account_deleted`、`account_suspended`、`account_unsuspended`）。
   - 审计行里的 IP 前缀和 UA 在全局审计页同样不显示（和账号详情一致，ADR-67 第 5 条不改）。

5. **计数器和依赖状态，在内存里**。hub 进程里一组原子计数器，从启动算起：`login_ok`、`login_fail`、`accounts_created`、`ws_auth_fail`（设备认证失败）、`rate_limited`（任何一处限速触发）、`quota_rejected`（任何一项配额拒绝）、`envelopes_forwarded`、`envelopes_undelivered`（对端不在线或被背压丢弃）、`emails_sent` / `emails_failed`、`pushes_sent` / `pushes_failed`。只有数量，没有账号、设备、IP 的维度。依赖状态：`smtp`、`push`、`github`、`google` 各记最近一次成功和最近一次失败的时间，在 hub 真的用到它们时记录，不主动探测（不发测试邮件）；推送订阅已失效（`404` / `410`）不算推送服务的失败。重启后都从零开始。

6. **采样落库**。每 5 分钟（对齐到整 5 分钟）往新表 `hub_samples` 写一行：时间戳（主键）；此刻的在线计数（`online_accounts`、`online_devices`、`online_daemons`、`online_clients`、`connections`、`previews`）；库里的账号数和设备数；第 5 条里各计数器在这 5 分钟里的增量。保留 30 天，每小时清理。表里没有任何账号、设备或 IP。hub 停着的时段没有行。
   - `GET /api/admin/series?range=24h|7d|30d` → `{ step_ms, points: [...] }`。`24h` 是原始的 5 分钟一点，`7d` 合成 1 小时一点，`30d` 合成 4 小时一点；合并时在线计数和总数取桶里的最大值，计数器的增量求和。没有数据的桶不出现。

7. **`GET /api/admin/status` 改成分组的结构**：
   - `instance`：`mode`、`version`、`started_at_ms`、`uptime_ms`；
   - `online`：原来的九项在线计数；
   - `accounts`：`total`、`suspended`、`custom_quota`、`new_24h`、`new_7d`、`new_30d`；
   - `storage`：`backend`（`sqlite` / `postgres`）、`db_size_bytes`、`devices`、`audit_rows`、`queue_enabled`；
   - `dependencies`：`database`（这次请求现查一次）、`smtp`、`push`、`github`、`google`，每项 `{ name, configured, ok?, last_ok_ms?, last_error_ms? }`；
   - `counters`：第 5 条的计数器，从启动算起；
   - `client_versions`：此刻在线的永久连接按（设备类型，自报的版本）计数，取最多的 20 组，其余合成一个 `other` 数；版本号是客户端自己报的，截到 32 个字符；
   - `config`：生效配置里不敏感的部分——启用的登录方式、`multi` 的默认配额四项、预览是否开启、是否配了支持邮箱、`ANYCON_ADMIN_EMAILS` 的个数、审计和采样的保留天数、`/metrics` 是否开启。没有任何 secret，也没有邮箱地址。

8. **`/metrics`**：配了 `ANYCON_METRICS_TOKEN`（至少 16 个字符，否则启动报错）才有，请求要带 `Authorization: Bearer <token>`，不对 `401`；没配时 `404`。Prometheus 文本格式：第 5 条的计数器、在线计数（gauge）、`anycon_hub_build_info{version,mode}`。标签里没有账号、设备、IP。它和管理页读的是同一组计数器。取代原来计划的 `ANYCON_METRICS` 开关。

**原因**：

- 分模块按「管理员来这里要回答什么问题」分：现在有没有事（概览）、找到一个人并处置（账号）、谁在什么时候做了什么（审计）、hub 自己跑得怎么样（系统）。叠在一页里，每一块都只能做成摘要。
- 缺省最新注册在前：运营者看账号列表多半是看新来的人；老账号用搜索和过滤找。
- 总数放响应头：响应体仍是裸数组，和 § 2.5 的分页约定一致。
- `last_seen_ms` 冗余存一列：按它排序要翻页，翻页要索引；每次从 `devices` 聚合，排序就得扫全表。它由已有的 `devices.last_seen_ms` 推出，不是新的一类数据。
- `actor_id` 单独一列：操作者原来只在 `detail` 这段 JSON 文本里，查不了「某个管理员做过什么」。不回填旧行：回填要在迁移里按后端各自的 JSON 函数解析文本，解析失败会让迁移失败、hub 起不来；审计只留 90 天，缺口自己会过去。
- 趋势存在 hub 自己的库里：自建的人和 2 核 2 GB 的公共 hub 都没有 Prometheus（deploy.md § 7.2）。5 分钟一行、30 天约 8600 行，可以忽略。合并在读的时候在进程里做，两个存储后端不用各写一套聚合 SQL。
- 采样表用固定的列，不用一段 JSON：运营者可以直接用 SQL 查，类型也明确。以后加指标要加迁移，可以接受。
- 依赖状态被动记录：主动探测 SMTP 要么发信要么只测到握手，前者骚扰、后者说明不了能不能送达；真实调用的结果最说明问题。代价是没人用到的依赖没有状态，界面写「还没有调用过」。
- `/metrics` 要 token：hub 通常整个放在反代后面对公网，不带鉴权的 `/metrics` 等于把在线人数和登录失败数公开；要求运营者在反代上另拦一条路径，容易漏。Prometheus 原生支持 bearer token。
- 状态接口直接改结构、不留旧字段：它唯一的调用方是同一个 release 里的 Web UI（Web UI 的代码由 hub 下发）。

**否掉**：

- **只接 Prometheus + Grafana，管理页不画趋势**：见原因；`/metrics` 给已经有这套东西的人用，不是前提。
- **在账号列表里做批量操作（批量停用、批量删除）**：误操作的代价按账号数放大，现在没有需要它的场景。出现了再定，届时要有预览和数量上限。
- **拆分管理员角色（只读的客服角色）**：要改授权模型（§ 2.4 的「有效管理员只有一份实现」）。管理员多于几个人时再做。
- **在审计页和账号页显示 IP 前缀、按 IP 前缀聚合登录失败**：ADR-67 的理由不变。处理撞库时它有用，等做专门的滥用处置时单独决定。
- **按账号的用量统计（每个账号转发了多少信封）**：这是流量日志，不是管理需要的元数据；采样表和计数器都不带账号维度。
- **维护公告（重启前给在线的人发通知）**：要加协议消息，和这一条无关。

**代价 / 限制**：

- 计数器和依赖状态重启后清零；采样里每次重启前最后不满 5 分钟的增量丢掉。
- `hub_samples` 是 hub 多存的一类数据：只有总量，保留 30 天。[architecture.md § 5.6](architecture.md) 和数据表清单随之更新。
- `status` 里的 `audit_rows` 是一次 `COUNT(*)`，审计表很大时这一个请求会慢；页面 30 秒才刷新一次。
- 版本分布来自客户端自报的字符串，不可信，只用来看升级进度。
- 管理员账号被盗时多拿到的是聚合数字和「设备 id → 账号」的对应（跳转接口）；账号的元数据和审计他本来就看得到。

---

## ADR-69 Antigravity CLI 走原生 ACP profile

**背景**：Gemini CLI 的个人用户于 2026-06-18 迁到 Antigravity CLI（`agy`）。它能作为通用 ACP agent 接入，但 `agy acp` 的扩展需要 adapter 解释，不能由客户端按 agent 名字判断（ADR-24）。以下线路行为实测于 2026-12-01，agy 1.5.21、Antigravity Starter Quota。

**决定**：

1. **一等 agent**：id `antigravity`、label `Antigravity CLI`、driver `antigravity-acp`、配置 `[agents.antigravity]`、默认 `agy acp`；没装仍列在 `agent.list` / `doctor`，名字在通用 ACP 注册表里保留。复用 ADR-47 的连接、权限、选项、续接和共享进程；专属行为只在 Antigravity profile 开启。`-32000` 是未登录；不调 `authenticate`，引导 `agy`、`agy acp --login` 或 API key 的 `GEMINI_API_KEY`。
2. **系统提示**：仅当 `initialize.agentCapabilities._meta.antigravity.systemPrompt.append` 是 `true` 时声明 `system_prompt`。规则和调用方的追加文字一起放进 `session/new.params._meta.antigravity.systemPrompt.append`；没有 `antigravity` 命名空间的写法不生效。原始文字随会话落盘；无 `_meta` 的新进程续接仍然服从它。续接时给一个不相关的追加，模型同时答出了新、旧两个指令里的值，证明它不是替换；所以 `resume` / `load` 不重发，只有原会话不存在、回退 `session/new` 时发。已有会话不接受修改或清除这段文字，避免设置看起来改了，agent 仍执行旧指令。
3. **工具和用量**：通用 ACP 的命令、路径、搜索等键不区分大小写，识别 `CommandLine` / `command_line`。Antigravity 只在 shell 结果完全匹配已知时间戳、退出码和输出边界时剥包装；其它形状原样保留。覆盖已有文件的完成 diff 带 `oldText`，据此记修改而非创建。Antigravity 的 `PromptResponse.usage` 是本 turn 合计（含多次模型调用），四个输入 / 输出 / 缓存计数字段直接映射；`outputTokens` 已含思考，不能再加 `thoughtTokens`，协议不另存 `thoughtTokens` / `totalTokens`。通用 ACP 仍不读这份草案字段；`usage_update` 的窗口占用照旧，套餐标识没有占用百分比，不生成账号用量窗口。
4. **插话**：新的 `session/prompt` 顶掉正在运行的请求，旧请求立即答 `end_turn`、无用量；更新和最终的 stop reason / usage 归最新请求，不因旧响应关闭 anycon turn。取消先答所有待答请求，再发一次 `session/cancel`。agy 在权限或提问待答时拒绝插话并保留原请求：已知待答就让 daemon 将消息排到下一轮；线上的竞态拒绝不结束当前 turn，提示用户回答后重发。在结束这一轮的最新 prompt 正常完成时发该插话的 `InterjectionRead`。被取代的 prompt 也会收到 `end_turn`，它不足以确认送达。
5. **后台唤醒**：`run_command` 的 daemon 命令带 `NotificationTimeoutSeconds` 时，原 prompt 响应之后观察到了工具更新、文本和 `usage_update`，没有第二个 prompt 响应或其他可靠结束标志。没有 turn 时收到实际输出、计划、工具或待答请求，adapter 发 `TurnStarted` 并转发；没有 prompt 在跑、没有未完工具和未答请求，且静默 30 秒时收尾。窗口取 30 秒，因为模型两步之间的静默常常超过几秒：实测一次只有约 1 万 token 上下文的唤醒里，工具完成后过了 4.15 秒模型才开始下一步，上下文越大间隔越长。窗口太短会把一次唤醒拆成多个 turn，每个都推一次「turn 完成」，派发的会话还会在清单项的「经过」里留下几段不完整的报告。代价是后台活动结束后，会话多显示「运行中」最多 30 秒；两段活动之间静默超过 30 秒时仍会分成两个 turn。`session/load` 重放仍吞掉；没有可靠的后台任务计数，不发 `Background`，休眠期间仍可能被 `idle_timeout` 收掉。没有 prompt 响应的 turn 不估算 token 数。
6. **模式**：来自 `configOptions`，`plan` 标 safe，`default` / `accept-edits` / `auto` 标 normal；只有 `auto` 标 unattended（并不保证不问人）。`--dangerously-skip-permissions` 是启动参数，不作模式暴露。

**否掉**：

- **无头 stream-json**（`agy -p --input-format stream-json --output-format stream-json`）：需审批的工具被软拒绝，不能把审批交给外部程序，也不能中断或改模型。同 ADR-26 否掉 `codex exec`。
- **`no_push` 及按启动指纹分池**：`agy acp --settings '<json>'` 报未定义参数；把顶层 `--settings` 放在 `acp` 前虽能启动，但设了 `permissions.deny = ["command(git push)"]` 后，`default` 模式仍发出 `git push` 审批请求（在临时非仓库目录里拒绝，没有执行）。第一种启动方式不可用，第二种连 `default` 都不能保证直接拒绝，所以不再花额度测其余模式和跨会话隔离。不能用提示词或 adapter 在审批时过滤来代替 CLI 拒绝规则（自动批准的动作可能不发审批）；不改写用户的 `settings.json`。派发仍需明确 `no_push: false`（§ 22.5）。

**代价 / 限制**：没有 ACP `rewind`（仅 TUI 提供）；共享进程没有会话级 `env`；协议没有斜杠命令列表事件，不转发 `available_commands_update`，但命令仍可作为文字发送（例如 `/schedule`）。免费档实测没有费用，adapter 不估算。详见 [Antigravity adapter 映射表](../crates/adapters/src/antigravity/README.md)。

---

## ADR-70 daemon 更新用 GitHub 来源证明离线校验，并在启动失败时回滚

**背景**：ADR-57 只提示新版本。独立二进制可以自己替换，但下载的代码会以 daemon 用户的权限执行。启动失败也可能表现为进程一直卡住。例如 macOS 在 ad-hoc 签名的 cdhash 改变后，可能在扫描外置卷或文稿时等待没有显示的 TCC 授权提示。

**决定**：

1. 自更新适用于有安装标记的 macOS / Linux 独立二进制（arm64、x64）。安装脚本写标记，已有独立安装可由本机 `anycon update` 取得用户确认，等更新健康提交后补写标记。root 运行时自更新不可用。Homebrew、Cargo、开发构建和只读安装目录仍按原方式升级。
2. 缺省检查开启，自动安装缺省关闭。机器主人可打开 `update.auto`，在本机用 `anycon update`，或允许普通已配对设备在 Web 设置触发。同样只在本机设置 `update.remote`（缺省开），远程只能装节点检查已发现的版本。Twin 设备不具备该权限。
3. 从固定的 GitHub 发布和下载主机取压缩包和来源证明。安装时使用编译进二进制的 Sigstore public-good 信任根，校验 Fulcio 证书、Rekor 证明与 SET、有效期和 DSSE。OIDC issuer 与 GitHub Actions 匹配，SAN 与本仓库的发布工作流及精确版本标签匹配，签过名的 SLSA v1 声明将压缩包名称和 SHA-256 绑定在同一项。
4. 下载、校验及 `--version` 自检后原则上等空闲才重启，本机可用 `--now`。同目录原子替换并留旧版。旧版在原服务主 PID 上监督新进程；新进程启动失败或健康超时则还原旧二进制和迁移前的 SQLite 快照，再启动旧版。启动失败、健康超时或快照失败的版本仅允许本机重试，正常停止或机器重启引起的回滚仍可自动重试。

**原因**：

- 来源证明把构建的仓库、工作流、标签和确切产物绑定在一起，避免把版本查询服务或下载主机当作代码执行的信任根。
- 原主 PID 监督子进程。试启动失败时 launchd / systemd 不会先收走监督进程，可以等候超时、结束子进程并还原旧版。
- 数据库迁移只向前，迁移前快照让旧版能再次启动。快照失败即终止试启动。

**否掉**：

- 另设项目签名密钥。发布凭据的保管和轮换会多出一套安全流程。
- 只比 SHA-256。摘要能检测传输变化，单独使用不能证明可信的发布流程生成了产物。
- 缺省打开自动安装。安装和对 GitHub 的联系由机器主人选择。
- 这一版支持 Windows。运行中的 exe 和计划任务使用的 `anyconw.exe` 需要另一种替换机制。
- 由新版进程自己判断回滚。进程可能在健康标记之前卡在内核里，无法执行任何回滚代码。

**代价 / 限制**：

- 信任本仓库的发布工作流（能改它或推版本标签的人）、GitHub Actions OIDC 和 Sigstore public-good。禁止联系 Rekor 或运行时刷新信任根。内置根不再涵盖签名或上传的新密钥时校验失败，用户须手动升级。
- `sigstore-verify` 固定为 0.17.0，升级这个迭代较快的库属于安全相关改动，需要重跑真实夹具和篡改测试。
- 只有发布流程开始上传 bundle 之后的版本可供自更新。GitHub 及其下载主机看得到安装请求的 IP、时间和请求版本。
- 校验依赖 Rekor v1 的 SET 与日志证明。GitHub 若改发只有 Rekor v2 或只有 RFC 3161 时间戳的 bundle，现有客户端会校验失败，需要手动升级。
- 迁移回滚时恢复旧快照，失败试启动期间写进数据库的数据会丢失。一个写不出快照的节点会在迁移前回滚。
- macOS 上替换 ad-hoc 签名的二进制会改变 cdhash，TCC 可能要求重新授权外置卷、文稿等目录。launchd 任务里的授权提示可能看不到，workspace 初次扫描卡住会导致试启动超时并回滚。
- 试启动的服务进程树和停止行为见 [daemon.md § 24](spec/daemon.md#24-更新检查)。

---

## ADR-71 会话分叉引用历史，第一次发送时分叉 agent 对话

**决定**：`session.fork` 保存 `forked_from { session_id, seq }` 和待分叉的 agent 句柄。来源水位是调用时源会话的末尾，源会话有 turn 或消息排队时拒绝。首次拉起由 adapter 创建自己的 agent 会话，成功后丢弃待分叉句柄。新 worktree 从源分支当时的提交开始，沿用源 worktree 的比较基准，scratch 复制到独立目录。协议、工作位置和错误见 [daemon.md § 7.8](spec/daemon.md#从会话末尾分叉)。

**原因**：anycon 的历史是展示和搜索用的事件流。agent 恢复需要自己的原生会话，里面还有工具消息、压缩上下文等原生状态。用原生分叉可以保留这些状态，而历史引用让客户端看到同一个源事件，不重复存储附件或污染全文搜索结果。

**否掉的方案**

- 把源事件复制到新会话。会重复存事件和附件引用，同一段对话在全文搜索出现多次，还要定义用量、权限卡片和已读水位如何复制。
- RPC 返回前强制创建原生分叉。Claude Code 要等到第一条用户消息才建立原生会话，纯分叉不该为此发一条额外的消息。延后创建也让 adapter 错误能沿用会话的恢复流程。
- 让两个会话共用源 worktree，或复制它的未提交改动。共用会使并行修改互相影响；未提交状态涉及暂存区、忽略文件和本机文件，语义难以预测。从提交新建 worktree 能得到确定的基点。
- 允许任意历史消息作为分叉点。anycon 事件和 agent 原生消息没有通用的一一映射，先支持空闲会话的末尾，分别交给 adapter 确定原生边界。

**代价**：看历史需要再读源会话；删除来源会丢失这部分 anycon 历史的展示。源原生文件被外部删除时，新会话首次发送会失败。没记录原生边界时，模型看到的内容可能多于客户端固定水位内的历史。

**已被 [ADR-76](#adr-76-从某一轮结束时分叉每一轮结束时记下分叉点) 部分修订**：「否掉：允许任意历史消息作为分叉点」收窄为不允许任意消息；每一轮结束时记下的分叉点可以作为起点（`session.fork` 的 `at_turn`）。


## ADR-72 原生会话按项目导入，可接管或分叉副本

**决定**：在项目内从 adapter 列出原生会话，导入时再次查询并按 canonical cwd 验证归属。接管保存续接句柄并在一个写事务中检查占用。副本保存待分叉句柄，首次发送时调用 agent 的原生分叉。摘要和 ZIP 保存来源，anycon 历史从空开始。

**原因**：用户从终端换到手机或浏览器时可以继续使用原生对话。终端仍在使用时，独立的 agent 会话可以避免同时写源对话。两者沿用原生上下文的加载机制，工作目录和权限受节点现有规则约束。

**否掉的方案**

- 只做接管。终端和 anycon 可以并发写同一个对话，daemon 无法检测终端是否开启。
- 只做副本。终端再次续接时看不到 anycon 的新增消息，且只有支持分叉的 agent 能导入。
- 把旧原生历史翻译为 anycon 事件。各 agent 的工具、权限、压缩记录和子会话格式不同，必须另定映射和搜索语义。先让 agent 保留自己的历史。
- 直接信任客户端给的 id。合法的 id 可能属于别的目录或 agent，客户端不能据此绕过项目范围。

**代价**：接管需要用户避免并发写入。副本以首次发送时的原生末尾为分叉点。查询需要短期子进程或有界的本机文件读取。旧消息不会出现在 anycon 历史里，能发现哪些会话取决于 agent 索引、磁盘记录和查询预算。详见 [daemon.md § 7.8](spec/daemon.md#从终端导入)。

---

## ADR-73 子会话记下创建它的会话，左栏挂一层

**背景**：anycon 里的 agent 常用 `anycon new` 或 MCP `create_session` 开新会话跑子任务。左栏里这些会话和创建它们的会话平铺在一层，多了以后看不出谁是谁的。

**决定**

1. `session.create` 接受可选的 `origin_session`，本节点有这个会话时记在新会话上，没有就丢掉、照常创建（[daemon.md § 7.8](spec/daemon.md#来源会话)）。
2. `anycon new` 和 `create_session` 从 `ANYCON_SESSION_ID`（[daemon.md § 5.5](spec/daemon.md#55-子进程环境)）自动带上，不加命令行参数：agent 不需要知道自己的会话 id，也不需要改提示词或配置，已经这样用的脚本直接生效。清单项和规则的来源会话用的是同一个变量。
3. Web 左栏把子会话收在父会话那一行下面（[web.md § 3.1](spec/web.md#31-桌面-1200px)），只挂一层：顺着 `origin_session` 找到最上面那个能挂的祖先，子、孙都在它下面。
4. 只有父会话没归档、和子会话在同一个节点、同一个项目（或者都是临时会话）时才挂；否则子会话照常平铺在自己的项目里。
5. 分叉不继承：分叉是用户另开的一支，历史关系已经在 `forked_from` 里。

**原因**

- 只挂一层：左栏默认 260px 宽，逐层缩进很快没有位置放标题；要看的是「这一摊活里还有哪些在跑、哪个在等我」，这一层就够。
- 不同项目不挂：左栏按项目分组，项目行的待审批个数、在项目里找会话都靠这一点。把别的项目的会话挂过来，它在自己的项目里就消失了。
- 值是自报的：它只决定列表怎么摆，不给任何权限，所以不核对调用方是不是真的那个会话，和 `todo.add` 的 `origin_session` 一样。

**否掉的方案**

- 给 `anycon new` 加 `--parent`：要 agent 记得带、带对，已有的用法不会生效。
- daemon 从调用方进程反查它属于哪个会话：依赖进程树，跨平台实现不同，经 hub 连接时查不到。
- 在左栏画整棵树：见上面的宽度理由。
- 回填旧会话：库里没有「谁建了谁」的记录，从事件流里解析命令输出来猜会猜错。

**代价**

- 共享进程的 ACP agent 没有 `ANYCON_SESSION_ID`（[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)「代价」），它建的会话照旧平铺。
- 升级前建的会话没有这个字段，照旧平铺。
- agent 清掉或改掉环境变量就记不上或记成别的会话，影响限于左栏的摆法。
- 父会话归档或删除后，子会话回到平铺。

---

## ADR-74 会话回退保留原事件，以 agent 原生检查点为准

**决定**：仅允许空闲会话回退到自己开启一轮的用户消息之前。按消息保存 adapter 私有回退点。成功时追加回退事件，原有事件保留。Codex 即时回退分页线程，Claude Code 的对话截断在下一轮启动时执行。选择两个范围时，文件完整恢复后才提交对话回退。

**原因**：原生历史包含工具调用、压缩和 agent 内部状态。保留事件流可以继续翻页、搜索和按水位查看分叉来源，同时保留用量和清单里的结果。界面可在用户操作前查询两个范围的可用性。

**否掉的方案**

- 从库里删掉回退区间。会使历史水位、搜索结果和分叉来源失去原来的含义。
- 用 Git 恢复文件。Git 不知道哪些是 agent 编辑工具改的，也无法覆盖未跟踪文件、非 Git 项目和 scratch。用 Git 回滚容易覆盖用户自己的改动。
- 在回退 RPC 当时让 Claude Code 截断对话。stream-json 续接需要一条用户输入才能建立新的分支。等待真实下一轮可以避免发送一条人为提示词。
- 解析 Claude Code 会话文件找用户 UUID。stream-json 支持发送时指定 UUID；使用该接口不依赖磁盘文件格式，也不用回显图片。
- 给文件恢复做事务。需在 daemon 复制 agent 的检查点机制，或在恢复之前快照整个工作目录。磁盘开销和覆盖其它写入的风险超出此操作的收益。

**代价 / 限制**：仓库、用户或进程的外部改动可能让检查点失效。文件恢复失败可能已改过一部分工作目录，成功退出的 CLI 也可能跳过路径；daemon 保留对话并警告。Claude Code 在自己的本机配置目录维护文件备份并决定保留时间，`file_checkpoints` 可关闭新检查点。备份和原生检查点不随 ZIP 移动。旧轮次没有回退点；Claude Code 的原生边界未知时也不能回退对话。详见 [daemon.md § 7.8](spec/daemon.md#回退到用户消息之前)。

---

## ADR-75 远程放宽节点配置：节点口令作为主人确认

**背景**：anycon 的用途是在 Web UI 上操作 agent，但好几项功能要先登录到节点、手改 `config.toml` 才能用：Twin 要配 `judge.backends.*`；会话之外预览一个端口要写 `preview.allow_ports`；关联目录、会话 env、把任何一个「只能收紧」的开关重新打开，都要在机器上 `anycon config set`。[ADR-43](#adr-43-远程修改节点配置白名单安全相关的只能收紧) 的理由是「已配对设备可能被盗，放宽权限必须在机器上做」。文档里已经有两个事实削弱了它：

- 已配对设备拥有 agent 的全部权限，并且自己答复它的权限请求（[architecture.md § 5.6](architecture.md#56-威胁模型)「已配对设备滥用权限」），所以它可以让 agent 去改 `config.toml`；
- 节点口令早就允许远程设置，理由是限制已配对设备不增加安全（[ADR-36](#adr-36-账号内接入账号负责路由daemon-负责开门)）。

于是旧规则让正常用户多跑一趟机器，却拦不住被盗的设备。要保护的是别的东西：持有已配对设备（丢手机、复制了浏览器里的 IndexedDB）但不知道节点口令的人，不该能悄悄放宽节点的限制。

**决定**：

1. **机器上留下的主要是三类**：让节点连不上的、能把机器上的秘密读出来的、能留下一个与模型无关的持久后门的；另有几项不属于这三类，各有自己的理由（第 10 条：`update.*` 管对外联系和安装更新，`workspace.root` / `extra_roots` 要重启，`enroll.*` 有专门的 RPC）。其余白名单上的键都可以远程配置；放宽要过一道已配对设备没有的因素：节点口令。
2. **`tighten_only` 的含义变成「收紧自由，放宽要主人确认」**。`node.set_config { changes, password?, extended? }`：每个键有自己的「放宽」判断（开关 `false` → `true`；允许类的列表多出条目；`dangerous_modes` 这种「标得越少越松」的列表少了条目；保留期变短，`forever` / `0`（不清理）最长）。有放宽类的改动就要带 `password`。顺序是先整体校验、再确认、最后写盘，任何一步失败都一项不写；校验错误（`invalid` / `not_editable` / `env_override`）优先于确认错误。确认没通过回 `forbidden`，`data.field` 是第一个放宽的键，`data.reason` 是 `owner_required` / `owner_password_unset` / `owner_password_untrusted` / `owner_backoff`（带 `data.retry_after_ms`）/ `owner_wrong_password`。`NodeConfigResult.owner_confirm { status: ready | unset | untrusted, retry_after_ms? }` 让客户端在提交之前就知道能不能确认。
3. **节点口令是主人级秘密**：
   - 只有在**节点本机**设的口令（`anycon passwd`）才是 `trusted`，才能做主人确认。远程第一次设置口令仍然允许（接入功能不变），但设出来的口令不算（`trusted = false`）。
   - 节点已经有口令时，远程改 / 清除要带 `current_password`（缺 → `current_password_required`，错 → `owner_wrong_password`）；改完沿用旧口令的来历，不会因为远程改了一次就变成可信。本机 socket 上的调用不需要当前口令，设出来的是 `trusted`；自报是 `mcp` 的本机连接按远程处理。
   - 迁移 `0026_enroll_password_owner` 之前就存在的口令来历不明，一律按不可信：升级后要在机器上 `anycon passwd` 重设一次，远程放宽才起作用。
4. **失败计数独立，并和口令接入共用**：主人确认连续输错有自己的持久计数，满 3 次后每次要等 2^(n−3) 分钟，封顶 24 小时，不会永久锁死；悲观计数（先落盘再比对，崩溃也算一次）、同时只处理一个确认。三个确认入口（`node.set_config` 的放宽、`node.set_judge_backend` 的 `api` 种类、远程改 / 清除口令）共用这个计数。**口令接入的每次尝试同样记一次**，并受它的退避约束：接入和主人确认用的是同一个口令，如果接入这条路径能不受同样的退避地猜，就成了绕过。`node.set_enroll_enabled { password: true }`（解除接入锁定）只清接入的计数，不清这个。输对（含口令接入成功）清零；在本机重设口令清零；清除口令一并消失。连续输错满 3 次通知其他已配对设备（`password_failures`）。
5. **白名单扩大**，按键的类别（完整列表和范围见 [daemon.md § 3](spec/daemon.md#3-配置-configtoml)）：
   - 收紧自由、放宽要确认：`workspace.link_roots`、`workspace.trash_retention_days`、`workspace.scratch_retention_days`、`sessions.history_retention`、`permissions.allow_dangerous_modes`、`permissions.allow_session_env`、`permissions.session_env_allow`、`preview.enabled`、`twin.enabled`、`twin.accept_links`，以及按 agent 的 `agents.<id>.enabled`、`agents.<id>.dangerous_modes`（ACP 是 `agents.acp.<id>.…`）；
   - 任意改（带范围）：新增 `sessions.max_attachment_bytes`、`worktree.include_max_files`、`worktree.include_max_bytes`、`agents.probe_interval`。
   - 新的取值种类 `list`（字符串数组，`max` 是条目数上限，重复条目只留第一个）。几个键因此改成热加载：`workspace.trash_retention_days`、`workspace.scratch_retention_days`、`agents.probe_interval`、`agents.<id>.dangerous_modes`。
   - **`extended` 选择加入**：已发布的 Web 客户端不认识 `list`，并且把 `tighten_only` 一律当作「只能关掉的开关」。所以 `node.get_config` / `node.set_config` 不带 `extended: true` 时，只返回旧客户端认识的项（去掉 `list` 项和非开关的 `tighten_only` 项），形状和以前一样；写白名单里的键不受这个标志限制。
6. **判断后端可以远程管理**（[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 4 条原来说地址和密钥只能写在机器上）：`node.set_judge_backend`（新建或整体替换 `[judge.backends.<name>]`）和 `node.delete_judge_backend`（删除，并清掉指向它的 `judge.extract` / `triage` / `advisor`）。
   - `kind = agent` 不需要确认：已配对设备本来就能在完整会话里跑这个 agent，一次不带工具的单次调用只会更少。
   - `kind = api` 要主人确认：daemon 会把分拣 / 提炼的内容发到调用方指定的服务，而且设备被吊销之后还会继续发。
   - 远程不能设 `api_key_env`：否则远程调用方可以把 `base_url` 指向自己的服务器，再指定机器上任意环境变量，daemon 就会把它发出去。`base_url` 只接受 `https`。用了 `api_key_env` 或回环 `http` 地址的后端是在机器上定义的（`NodeInfo.judge.backends[].remote_editable = false`），远程不能替换、不能删（`data.reason = local_backend`）。
   - 密钥只写不读：不进任何结果、日志、审计、错误和 `Debug` 输出。替换已有的 `api` 后端时可以省略 `api_key` 以沿用已存的密钥，但只有 `format` 和生效的 `base_url` 都没变才行，否则 `invalid`（`data.reason = key_required`）：只改地址就会把已存的密钥发到新主机。
   - 自报 `mcp` 的连接和 Twin 设备不能调这两个方法；远程新建时节点上最多 20 个后端（只在远程新建时检查，`config.toml` 里手写的后端数不受限）；`judge.backends` 被环境变量覆盖时 `forbidden`（`env_override`）。能力标志 `node.info.capabilities.judge_backends`。
7. **预览端口可以远程管理**：`preview.ports { include_blocked }` 额外列出探测到的、现在不能预览的本机监听端口（`blocked`，最多 200 个），`preview.set_port_allowed { port, allowed }` 加 / 删 `preview.allow_ports` 里的条目（远程加端口时最多 64 个，只在远程写入时检查，`config.toml` 里手写的名单不受限；本机 hub 的端口永远加不进去）。**不要主人确认**：只有已配对设备能拿到预览票据，而已配对设备本来就能让 agent 访问本机回环上的服务（[architecture.md § 5.6](architecture.md#56-威胁模型)「经预览访问 daemon 机器上的其他服务」）；删掉一个端口通过现有机制生效（端口策略每次读当前配置，隧道每 30 秒复核）。加端口仍然进审计并通知其他已配对设备。能力标志 `node.info.capabilities.preview_ports_admin`。
8. **审计和通知**：`config.changed`（放宽的改动多一个 `owner_confirmed: true`）、`judge.backend_set` / `judge.backend_deleted`、`preview.port_allowed` / `preview.port_disallowed`；确认没通过记 `config.owner_rejected` / `judge.owner_rejected` / `enroll.password_change_rejected`（只有键名和原因，没有口令）。放宽类的改动、新增 / 替换 `api` 后端和加预览端口生效之后，向其他已配对设备发 `node.security_event { settings_changed }`。
9. **CLI 护栏**：`anycon config set` / `config edit` 和 `anycon passwd` 的写操作在 anycon 拉起的 agent 里（环境里有 `ANYCON_AGENT`）一律拒绝。这是护栏，不是边界：agent 能清掉自己的环境变量，能执行 shell 的 agent 本来就能直接改文件。它防的是 agent 照常干活时顺手把安全开关改松。
10. **仍然只能在机器上**：`agents.<id>.command` / `env`、`agents.env`、新增自定义 ACP agent（等于远程执行任意命令）；`hub.url` / `hub.name`（改错了节点连不上）；`update.*`（`check` / `auto` / `remote`：对外联系和安装更新，ADR-57、ADR-70）；`workspace.root` / `extra_roots`（启动时才读，要重启）；`judge.backends` 里用 `api_key_env` 或回环地址的后端；`enroll.*`（有专门的 RPC）；以及白名单之外的一切。

**原因**：

- 旧规则把成本压给了合法用户（登录到机器），却没有拦住被盗的设备：被盗设备可以让 agent 改 `config.toml`。新规则用的因素是被盗设备没有的东西：口令不存在客户端上，设备私钥被复制也拿不到它。
- 主人确认放在 daemon 里，用本机设的口令，而不是引入新的秘密或设备等级：节点口令已经存在、已经有 Argon2id 存储、退避和通知。
- 必须本机设过才可信：否则拿着被盗设备的人可以远程把口令清掉再设一个自己的（节点没有口令时远程可设）。已有口令的远程改 / 清除要当前口令，把这条路堵住。
- 口令接入和主人确认共用一个失败计数，是因为它们验证的是同一个秘密；单独计数会让接入成为不受限的猜测通道。
- 预览端口不要口令：它只放开本机回环上的服务，被盗的设备本来就能让 agent `curl localhost`；而且不要口令，Web 里「看到一个服务、点一下就预览」才顺手。
- `agent` 种类的后端不要口令，理由是它没有超出已配对设备已有的能力；`api` 种类会把内容发出节点，所以要。

**否掉**：

- **继续只能在机器上**：见背景，成本落在合法用户，没有拦住被盗设备。
- **设备分级 / 「主人设备」**：要有一个把设备标成主人的流程，主人设备被盗就是全部失守；还要处理主人设备丢了怎么办。口令不绑设备，丢哪一台都不影响。
- **延迟生效、其他设备可以否决**：只有一台设备的人没人能否决，对他什么都没保护；有多台设备时，否决要有人及时看到。
- **单独的主人秘密**：第二个要用户记、要存、要备份的口令，换来的好处很小；节点口令本来就是长期秘密，把它定义成主人口令更简单。
- **放宽的预览端口做成临时授权**：不做，只有永久的，删除的操作很简单，临时授权要引入过期时间、续期和状态展示。
- **加预览端口、`agent` 种类的后端也要口令**：理由见上；多一次输入没有换到对应的保护。
- **远程支持 `api_key_env`**：见第 6 条。

**代价 / 限制**：

- **口令是在 Web UI 里输入的，hub 下发的 Web 代码能看到它**：和设备私钥、口令接入是同一个信任前提（[ADR-32](#adr-32-如实声明web-客户端代码由-hub-下发)）。主人确认防的是持有已配对设备但不知道口令的人（丢手机、复制 IndexedDB）经配置类 RPC 放宽节点设置，不防一个下发恶意 Web 代码的 hub。
- **这不是沙箱边界**：已配对设备仍然可以驱动一个有 shell 权限的 agent，那个 agent 可以直接改 `config.toml`；`ANYCON_AGENT` 的拒绝只是护栏。主人确认提高的是经 RPC 远程放宽的门槛，并让它被审计、被通知；它不会让被盗的已配对设备变得无害。
- **预览端口：被盗的已配对设备可以不要口令加一个端口，再预览那个端口上的服务**。它本来就能让 agent 去访问这些服务，所以这不是新增的能力；但经这个 RPC 加端口没有 agent 路线上会有的审批那一步。「加端口也要口令」因此是被否掉的方案，它没有换到对应的保护（见上），这里照实记下这点残余。
- **`api` 后端会让 daemon 把分拣 / 提炼的内容发给配置的服务**，密钥以明文存在节点的 `config.toml` 里（和手写 `api_key` 一样，文件是 0600）。
- **接入和确认共用退避**：拿到账号的人可以用口令接入反复猜口令，让主人确认暂时不可用（最长 24 小时一档，没有永久锁定），也会推迟合法的口令接入；在机器上 `anycon passwd` 重设口令会清零。
- **升级后要在机器上 `anycon passwd` 一次**，远程放宽才生效；在此之前，放宽类的改动回 `owner_password_untrusted`（没有口令时是 `owner_password_unset`），Web 提示怎么做。旧 daemon 不认 `password`，放宽照旧回 `tighten_only`，Web 提示在机器上 `anycon config set`。
- 白名单仍然是显式列出的：每个键要有收紧 / 放宽的判断，评审时看 `remote_config.rs` 里的表。
- 白名单里的键范围（并发 1–32 等）仍只约束远程写入。

---

## ADR-76 从某一轮结束时分叉：每一轮结束时记下分叉点

**决定**：daemon 在每一轮结束时，用 adapter 从续接句柄里取出的固定分叉边界（`Adapter::fork_boundary`：Claude Code 是这一轮最后一条顶层 assistant 消息的 UUID，Codex 是分页历史线程的 turn id）和这一轮开始时比较，变了就把这一轮结束时的续接句柄和 `turn_done` 的 seq 记下来。`session.fork` 带 `at_turn` 时用这个句柄当待分叉来源、用这个 seq 当 `forked_from` 的水位；`session.fork_check` 先告诉客户端能不能分。只固定对话，工作位置仍是分叉时的状态。Web 在每一轮末尾的复制按钮旁边放「从这里分叉」：最后一轮从会话末尾分叉，更早的轮次带 `at_turn`。规格见 [daemon.md § 7.8](spec/daemon.md#从某一轮结束时分叉)。

**原因**：

- 想换一种做法时，分歧点常在中间的某一轮，而不是最后；只能从末尾分叉时，要先回退源会话才能从中间开始，原来那条路也就折叠起来了。
- 分叉点就是「这一轮结束时的续接句柄」，和从末尾分叉用的是同一种东西，adapter 拉起子会话的路径不用变；adapter 只多一个只看句柄的纯函数。ADR-71 否掉任意消息，是因为 anycon 事件和原生消息没有通用的对应；按轮次记下 adapter 自己给的边界，就不需要这种对应。
- 比较「这一轮开始时和结束时的边界」而不是每轮都记：agent 没有回复、拉起失败的轮次边界不动，记下来的话，从它分叉的对话里其实没有这一轮，和界面上看到的不一致。
- 文件不回退：要回到那一轮的文件状态得有那一刻的快照，回退功能（ADR-74）用的 agent 文件检查点只覆盖编辑工具改过的文件，worktree 的提交也不按轮次记。说清楚「对话停在那一轮、文件是现在的」比给出一个不完整的文件状态更可预期。

**否掉的方案**：

- **从回退点推出分叉点**（下一条开启一轮的用户消息的回退点里存着它之前的边界）：要求下一轮存在、由用户消息开启、并且正常结束；agent 自己开的轮次和最后一轮都没有。还会把回退和分叉两个功能的数据绑在一起。
- **在 `turn_done` 事件上标出能不能分叉**：事件由 adapter 产生、经 daemon 转发，这个字段要改动所有构造它的地方；而能不能分叉还取决于之后有没有回退，事件写下之后就不再变。用 `session.fork_check` 在打开对话框时问一次。
- **分叉时也把文件恢复到那一轮**：见上，没有完整的文件快照；用 Git 只覆盖提交过的内容。
- **任意一条消息（包括一轮中间）作为分叉点**：仍然不做，理由同 ADR-71。

**代价 / 限制**：升级前的轮次、ZIP 导入和原生导入的历史没有分叉点，只能从末尾分叉。Codex 只有分页历史的线程有分叉点。每一轮多存一行续接句柄（随会话删除）。源原生会话文件被外部删除或截断时，第一次发送会失败，和从末尾分叉一样进入可恢复的错误。

---

## ADR-77 分享预览：访客票据按兑换人数和有效期限制

**状态：暂不实现。** 本条记下分享预览的设想方案和它带来的安全问题，作为以后重新考虑的起点。下面的「设想的方案」没有被采纳，规格、协议和隐私文档照旧描述现状。

**背景**：预览（[ADR-39](#adr-39-预览-dev-servernoise-隧道里的端口转发)）只给已配对设备用。把预览页的地址发给别人，对方只会看到「这个预览要从 Anycon 打开」：票据和 hub 令牌在 URL fragment 里交给预览页，预览页存进本浏览器的 IndexedDB、马上抹掉 fragment，Web UI 的「复制链接」也只复制 origin 和路径（[spec/web.md § 13.1](spec/web.md#131-web-ui-里的入口)）。但这只是界面上没给出口，不是密码学上的限制：票据和令牌都不绑定浏览器，手工拼出带 fragment 的启动链接，在别人的浏览器里同样能用（[ADR-66](#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀) 的「原因」和 [spec/hub.md § 13.8](spec/hub.md#138-预览域名和-hub-同站只有-single) 已经把「把指向自己节点的预览链接发给别人打开」算进了同站风险）。这样拼出来的链接有三个问题：它就是主人自己那张票据，撤销它就会断掉主人自己的预览；它能被转发给任意多的人；它占着签发设备每设备 64 个的令牌名额，主人刷新几次预览就可能把它挤掉。

想要的是把正在开发的页面给同事、客户看一眼，对方不用注册、不用配对，主人能限定多久、给几个人，并且随时收回。

**决定**：暂不实现。理由是下面这些安全问题，方案本身解决不了，只能限制和说明：

1. **访客拿到的是这个端口的完整访问权，不只是页面**：dev server 提供的源码（Vite 的 `/@fs/`、sourcemap）、dev app 的全部接口和 WebSocket。dev app 能写本机数据库、用分享者的密钥调第三方 API，访客也就能。对话框里的提示挡不住这些，「只读」模式也挡不住（见「否掉」）。
2. **链接是持有者凭据**：兑换之前，谁拿到链接谁就能占一个名额。兑换之后，访客票据存在预览 origin 的 IndexedDB 里，访客本人和 dev app 的 JS 都读得到，可以转手。人数上限限制的是兑换，不是转发。
3. **公共 hub 会成为给匿名访客提供任意内容的地方**：hub 看不到内容，没法审核。有人用分享做钓鱼页时，被浏览器安全名单标记的是整个预览域名（公共 hub 是 `aiplace.app`），所有人的预览都会受影响。打开之前至少要给分享单独配一个域名，把声誉风险隔开。
4. **削弱 ADR-39 的两条理由**：「只有拥有这台节点配对设备的人才能打开」，以及「公共 hub 不变成能托管任意内容的服务」。
5. **hub 多看到的元数据**：分享的存在、访客连接的时间、流量和 IP 地址。「hub 只看到元数据」仍然成立，但隐私文字要改（ADR-32）。访客还要同时信任 hub 下发的预览运行时和分享者。
6. **目录预览不能照搬**：目录票据等于整个项目目录里非隐藏文件的读权限，分享一份 HTML 报告就等于交出整个项目的源码。

**现状里已有的同类风险**：背景里说的「手工拼出启动链接给别人」现在就能做。[architecture.md § 5.6](architecture.md#56-威胁模型)「经预览访问 daemon 机器上的其他服务」一行的残余风险（拿到令牌和票据的人在过期前能访问这个端口）已经覆盖它，暂不实现期间不变。能用来限制它的仍然是：票据过期（`preview.ticket_ttl`，默认 24 小时）、「停止预览」（`preview.close`）作废这个端口的全部票据、吊销签发它的设备。

**重新考虑之前要定的**（括号里是起草时的倾向）：

- 「次数」的含义（按兑换的浏览器数，不按页面访问）；
- 是否包含目录预览（第一版不含）；
- 公共 hub 和 `multi` 是否默认可用（默认关，打开前先给分享单独配域名）；
- 创建分享要不要节点口令（不要，节点侧默认允许）。

**设想的方案**（未采纳）：

1. **访客不是设备**。访客没有配对、没有静态密钥、不调任何 JSON-RPC；它只是用一张**分享票据**打开预览隧道的浏览器。隧道的帧格式、Noise 模式（`NKpsk0`，[protocol.md § 11.2](protocol.md#112-握手)）、预览 origin 和 service worker 都不变；握手只多了方案第 4 条的兑换随机数、`PreviewHello` 里的访客票据和一个拒绝原因。
2. **第一版只分享端口，不分享目录**。目录票据（[ADR-62](#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)）等于整个项目目录里非隐藏文件的读权限，label 只按项目分；分享一份 HTML 报告就等于交出整个项目的源码。要分享报告，得先有按路径前缀收窄的票据，单独立项。
3. **daemon 签发分享票据（安全边界）**：已配对设备调 `preview.share { port, ttl_ms?, max_guests? }`，按端口策略（[spec/daemon.md § 19.3](spec/daemon.md#193-端口策略)）检查后签发 `{ share_id, label, port, ticket_id, psk, expires_at_ms, max_guests }`。
   - **独立的票据种类**：不走「剩余有效期过半就复用」，不占每设备 64 张的名额；每个节点同时至多 16 个未过期的分享。label 用这个端口原有的那个（预览 origin 不变）。
   - **有效期**：默认 1 小时，上限 24 小时，客户端给出 1 小时 / 8 小时 / 24 小时三档。**人数**：默认 3，范围 1–10。都由 daemon 校验，超出范围回 `invalid`。
   - 端口策略和普通票据一样：每次握手检查一次，隧道存续期间每 30 秒复核一次。分享绑定的是端口，不是进程：同一个端口换成别的服务、而它仍然符合策略时，访客看到的是新的服务。
4. **「次数」按兑换的浏览器数算，只由 daemon 数**：
   - **预览页先生成兑换随机数**：访客点「打开」时，预览页生成一个 16 字节的随机数，先存进 IndexedDB，再用分享票据握手。随机数放在 Noise 第一条消息的 payload 里：现在这个 payload 是空的，`psk0` 之后的 payload 是加密的，hub 看不到。
   - **daemon 按随机数算兑换**：第一次见到这个随机数时算一次兑换。daemon 把计数加一，签发一张**访客票据**（新的 `ticket_id` + `psk`，挂在这个分享下，过期时间和分享相同），把随机数和访客票据一起落盘，再放进加密的 `PreviewHello` 回给预览页。
   - **兑换是幂等的**：同一个随机数再来，daemon 回同一张访客票据，不再计数。现有运行时会自动重新握手：读不了的回复要重试，断线要重连，失步要重新握手（[spec/web.md § 13.2](spec/web.md#132-预览运行时)）。访客票据存好之前发生这些，也只算一次兑换。
   - 预览页把访客票据存进 IndexedDB、替换掉分享票据，之后的握手都用访客票据。
   - 已经兑换满 `max_guests` 次时，带新随机数的握手回拒绝 `share_exhausted`；已经兑换过的浏览器照常能用，直到过期或被收回。
   - **不按握手数算**：一个访客的重新握手很频繁，几分钟就能把次数耗光。
   - **不按 HTTP 请求或页面访问算**：一次页面加载是几十到几百个请求，service worker 的缓存又让一部分请求不进隧道，请求数和「看了几次」对不上。
   - **hub 不计次**：它不是安全边界，也分不出两条连接是不是同一个访客。
5. **兑换之前有一个需要点击的中间页**：预览运行时在 `/__anycon/enter` 收到分享启动参数时，先显示「这是别人电脑上正在开发的网页，经 Anycon 分享给你；内容不由 Anycon 提供或审核，不要在里面输入密码」和一个「打开」按钮，点了才握手兑换。
   - 一个目的是不让链接扫描器吃掉名额。IM 和邮件的链接预览只请求 URL，fragment 不会发出去，它们只拿到引导页；会执行脚本的扫描器停在中间页。
   - 另一个目的是让访客知道这不是 Anycon 的页面。
   - 浏览器不支持 service worker 时（一些 App 的内置浏览器），中间页提示用系统浏览器打开，而且不兑换。
   - 中间页的文字内置在预览运行时里，hub 不知道分享的是什么。
6. **hub 签发访客令牌（防滥用）**：已配对设备拿到 daemon 的分享之后，凭设备 token 调 `POST /api/preview/shares { share_id, node, label, expires_at_ms, max_connections }`。
   - **只有一个 id**：`share_id` 用 daemon 给的那个，hub 只把它当不透明的键。这样任何一台已配对设备从 `preview.list` 拿到 `share_id`，就能在两边都收回。
   - hub 的校验和预览令牌一样：设备和节点有配对关系，label 绑定到这个节点。
   - 回 `{ token, origin, expires_at_ms }`。`expires_at_ms` 被截到 `ANYCON_PREVIEW_SHARE_MAX_TTL` 以内（默认 24 小时）。`max_connections` 是这个令牌同时在线的预览连接数上限，客户端填 `max_guests`，hub 自己再截到 10 以内。
   - 每个账号同时至多 `ANYCON_PREVIEW_SHARE_MAX` 个未过期的分享（默认 16）。
   - 预览连接的认证照旧用 `auth { preview_token }`，hub 按令牌种类查。
   - `DELETE /api/preview/shares/:share_id` 可以由同账号的任何已配对设备调用。
   - 新表 `preview_shares`：`share_id`（主键）、令牌哈希、label、节点、账号、签发设备、创建和过期时间、`max_connections`，放在新的 migration 里。
   - **访客的 IP 不入库**：和其他连接一样只用于限速。
7. **两层都要作废**：
   - **daemon（作废分享和它下面的全部访客票据，对相关隧道发 `GOAWAY`）**：
     - 主人在 Web 里「停止分享」时调 `preview.unshare { share_id }`；
     - `preview.close { label }`（停止预览这个端口）时，连同分享一起作废；
     - 吊销签发分享的设备时；
     - `preview.enabled = false` 或 `preview.allow_share = false` 时。普通票据在关掉预览时保留，重新打开后还能用（[spec/daemon.md § 19.1](spec/daemon.md#191-配置与能力)）。分享不这样是有意的：重新打开预览，不该让已经发给外人的链接悄悄恢复。
   - **hub（删掉访客令牌，以 `4004` 关掉连接）**：
     - 签发设备被吊销、节点被吊销、主人调了 `DELETE` 时；
     - 账号被停用时，以 `4006` 关掉连接。
   - daemon 这一层是边界，hub 那一层是清理和防滥用。所以 hub 没删干净的令牌也打不开已经在 daemon 上作废的分享。
8. **开关**：
   - **节点**：`preview.allow_share`（默认 `true`，热加载），按 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 远程收紧自由，从 `false` 改回 `true` 要节点口令。
   - **hub**：`ANYCON_PREVIEW_SHARE`。`single` 默认开；`multi` 默认关，理由见「代价」里的公共 hub 一条。hub 关着时 `/api/config` 不给分享的入口，`POST /api/preview/shares` 回 `404 share_disabled`。
   - **能力标志**：`node.info.capabilities.preview_share`。旧 daemon 没有这个字段，读作 `false`，Web 不显示「分享」。
9. **谁能分享**：只有正式的已配对设备。自报 `mcp` 的连接和 Twin 设备调 `preview.share` 回 `forbidden`。agent 不能替用户把页面分享出去。
10. **审计、通知和列表**：
    - **审计**：创建 `preview.share_created`（端口、有效期、人数、签发设备），每次兑换 `preview.share_redeemed`（`share_id` 和这是第几个；没有 IP，daemon 也看不到 IP），作废 `preview.share_revoked`（带原因）。
    - **通知**：创建时向其他已配对设备发 `node.security_event { preview_shared }`，旧客户端读作 `unknown`。
    - **列表**：`preview.list` 多一个 `shares` 数组（`share_id`、端口、签发设备、过期时间、已兑换 / 上限、在线隧道数），节点设置的「预览」标签和会话页的预览视图都能看到并单独收回。
11. **Web 上的入口**：预览视图的工具条加「分享」，弹出对话框，选有效期和人数，并写明访客能拿到什么（见「代价」第一条）。
    - 确认后依次调 `preview.share` 和 `POST /api/preview/shares`，拼出 `<origin>/__anycon/enter#<启动参数>`（启动参数里多一个分享标记）。
    - 这是 fragment 唯一会进剪贴板的情形。链接只在创建时显示和复制一次，要再发给别人就新建一个分享。
    - 访客的流量和连接数算在分享者账号的预览预算里（`ANYCON_PREVIEW_BYTES_PER_MIN`、`ANYCON_PREVIEW_MAX_CONNECTIONS`），和主人自己的预览共用。

**方案的理由**：

- **为什么要双层授权**：和 ADR-39 一样，hub 不可信，所以门开不开只由 daemon 的票据和 Noise 决定。hub 那层从「只有拥有配对设备的人才能打开」放宽成「只有拥有配对设备的人才能签发能打开它的令牌」，仍然挡得住拿着随便一个 label 来中转的人。
- **为什么按兑换的浏览器数算**：这是 daemon 能可靠数、又和用户心里的「给几个人看」对得上的量。握手数会被重连放大；请求数和看了几次对不上。
- **为什么带随机数，又换发访客票据**：随机数让兑换幂等，否则运行时的自动重试会把一个网络不好的访客算成好几个。访客票据让「兑换」和「使用」分开，之后的重连不碰计数，daemon 也能沿用现有的票据作废机制，逐个列出和收回访客。两者都是持有者凭据，安全性和只用分享票据相同。
- **为什么不要节点口令**：已配对设备本来就能把这个端口的内容交给别人，比如让 agent 起一个公网转发，或者像背景里那样拼链接。分享没有给它新的能力，只是把这件事做成有限期、有上限、可收回、进审计、会通知的。这和 ADR-75 给预览端口不要口令的理由一样。
- **为什么默认有效期短**：链接一旦发出去就收不回内容，只能收回之后的访问。默认 1 小时覆盖「给人看一眼」，长的要主动选。

**否掉**：

- **访客做成受限设备（像 `twin` 种类那样）**：
  - 要有配对流程、密钥、hub 上的设备记录和账号配额，访客要么注册、要么走一遍接入；
  - 访客需要的只是一条隧道，不需要 JSON-RPC 的任何一部分。
- **要求访客登录 hub、按账号邀请**：门槛高。`multi` 上要先注册，`single` 上要先被部署者邀请成账号，后者给的权限远大于看一个页面。以后做「多账号 / 团队」时再考虑按账号分享。
- **直接把主人的启动参数复制出去**：见背景。收不回（收回就断掉主人自己的预览），数不了，还会被每设备 64 个的上限挤掉。
- **按握手数、请求数或页面访问数计次；hub 计次**：见「原因」。
- **「只读」分享（只放行 `GET` / `HEAD`）**：dev app 的表单和接口要 `POST`，HMR 要 WebSocket；而且 `GET` 本身就能拿到源码，也可能有副作用。这个名字会让人以为访客碰不到什么，实际挡不住。
- **分享目录预览**：见方案第 2 条。
- **不限有效期的分享**：不做，上限 24 小时，要更久就到期后重新分享。
- **经 hub 明文反代给访客**：仍然不做，理由同 ADR-39。

**方案的代价 / 限制**（安全问题的细节）：

- **访客拿到的是这个端口在有效期内的完整访问权**，不只是页面：
  - dev server 提供的一切，包括源码（Vite 的 `/@fs/`、sourcemap）和各种 dev 端点；
  - dev app 的全部接口，能写本机数据库，也能用你的密钥调第三方 API（比如在服务端路由里调模型的 dev app，访客能花你的额度）；
  - WebSocket。
  这些都和 dev app 在你自己浏览器里能做的一样，只是换成了你不认识的人。对话框里要照这个意思写。
- **链接是持有者凭据**：兑换之前，谁拿到链接谁就能用一个名额；兑换之后，访客票据存在预览 origin 的 IndexedDB 里，访客本人和 dev app 的 JS 都读得到，可以转手给别人。人数上限限制的是兑换，不是转发。能兜底的只有有效期、随时收回和审计里的兑换记录。
- **hub 多看到的元数据**：有一个分享（哪个账号、哪个节点、哪个 label、哪台设备签发、有效期、连接数上限）；访客连接的建立和断开时间、流量大小，以及 IP 地址（不入库，见方案第 6 条）。仍然看不到端口、路径和任何页面内容。
- **访客的信任前提**：访客的浏览器运行的预览运行时由 hub 下发（ADR-32），页面内容来自分享者的机器。访客要同时信任这个 hub 和分享者。中间页只能提示这一点，挡不住。
- **公共 hub 会成为能给匿名访客提供任意内容的地方**。这是 ADR-39 想避免的。hub 看不到内容，没法审核：有人用分享做钓鱼页时，被浏览器安全名单标记的会是整个预览域名，所有人的预览都会受影响。所以 `multi` 默认关；公共 hub 要打开的话，应先给分享单独配一个预览域名，把声誉风险隔开（第一版不做，打开之前另行决定），并依靠账号停用（[ADR-67](#adr-67-管理员的账号处置停用单独配额账号详情反馈和举报不进-hub)）兜底。
- **`single` 同站部署时**（[ADR-66](#adr-66-single-模式允许预览域名和-hub-同站hub-的-cookie-加-__host--前缀)），访客的浏览器里，预览代码同样能给这个域名种 cookie。对访客影响很小，因为它多半不用这个 hub，但同站风险表要加上访客这一列。
- **配额共用**：访客的流量和连接算在分享者账号的预览预算里，分享出去的预览开得多，主人自己的预览可能被限速或连不上。
- **访客打不开的情况**：浏览器不支持 service worker 时打不开；访客清掉浏览器数据之后再打开，要重新兑换，占一个新名额。

**以后实现时要同步改的地方**：

- **协议和生成物**：`crates/protocol`，改完跑 `just gen`，`schema/` 和 TS 的生成文件一起提交；`packages/protocol/src/constants.ts` 里手写的方法常量；`packages/protocol/tests/vectors/preview.json`（握手 payload 里的随机数）；[protocol.md § 5.7](protocol.md#57-预览adr-39)（`preview.share` / `preview.unshare`、`preview.list.shares`）和 [§ 11](protocol.md#11-预览隧道)（拒绝原因 `share_exhausted`，`PreviewHello` 里的访客票据）；`node.security_event` 的 `preview_shared`。
- **hub**：[spec/hub.md § 13](spec/hub.md#13-预览) 的接口、表、配置和作废规则；[deploy.md](deploy.md) 的环境变量。
- **daemon**：[spec/daemon.md § 19](spec/daemon.md#19-预览) 的分享票据、兑换和作废；§ 3 的配置键 `preview.allow_share`，以及远程配置的白名单。
- **Web 和预览运行时**：[spec/web.md § 13.1](spec/web.md#131-web-ui-里的入口) 的「分享」对话框和「fragment 不复制到剪贴板」的例外；§ 13.2 的中间页和访客票据的替换。
- **威胁模型和隐私文字**：[architecture.md § 5.6](architecture.md#56-威胁模型) 加「分享出去的预览」一行，并改「经预览访问 daemon 机器上的其他服务」一行；`docs/privacy.md`、`docs/privacy.zh-CN.md` 的预览一条；两份 README 的隐私要点；`SECURITY.md`。
- **旧条目的修订说明**：ADR-39 第 3 条、「为什么两层授权」和「代价」，ADR-66 的同站风险表（spec/hub.md § 13.8）加上「已被 ADR-77 部分修订」，ADR-62 注明目录预览不能分享。

---

## ADR-78 RPC 消息先独立压缩，再 Noise 加密

**决定**：JSON-RPC 保留 JSON。在 Noise 明文内部加一个标记字节：`0x00` 是原始消息，`0x01` 是裸 DEFLATE（RFC 1951）。`seal` 先压缩再调用原有加密分片逻辑，`open` 解密后检查标记、解压；外层整条 / 分片 / 重置框架不变。级别 6 兼顾压缩率和手机浏览器主线程的耗时，只有压缩体变小时才使用。每条消息独立压缩、不共享字典，小消息默认不压缩。解压输出最多 16 MiB，未压缩消息同样受限，拒绝损坏、截断和尾随字节；解密成功后的失败也要求重建传输。

`[transport] compression = true`、`compress_min_bytes = 1024` 热加载，每条消息发送前现读。远程阈值范围 256–1048576，手写值超范围仍可加载、使用时夹到范围；两个键只影响流量，远程任意改，不要求主人确认。`node.info.transport` 报当前值，客户端先用缓存、再用新值，未知时用默认值；包括 daemon 作为其他节点的客户端。接收方不按自己的开关拒绝任何一种形式。所有 RPC 都用该格式，包括配对确认；预览隧道保留现有传输格式。Web / TS SDK 客户端始终不压缩上传块，daemon 的大响应仍可压缩。本次发布的 daemon 和客户端一起升级，不改协议版本号。

**原因**：重复的 JSON 字段和 agent 输出压缩后能显著减少传输量，保留 serde + schemars 的协议唯一真源。标记在密文内部，hub 仍只路由密文。接收方限制解压后的大小，因为已配对的对端也不可信。

**否掉的方案**：

- **把内层改成 protobuf 或 MessagePack**：压缩后 JSON 的体积只差几个百分点，却需要替换 serde + schemars 的唯一真源和生成流程。
- **新增帧类型表示压缩**：帧头在密文外，hub 会看到哪些消息被压缩；帧头还是逐片的，压缩语义属于整条消息。
- **在 hub 或 WebSocket 层压缩**：hub 手里只有密文，没有可利用的明文冗余。
- **跨消息共享压缩上下文或字典**：小消息压缩率更好，但丢一条会破坏后续所有消息，并增强大小侧信道。
- **版本间能力协商**：没有需要维持兼容的已部署客户端；要求一起更新，免去协商和回退路径。
- **客户端压缩上传块**：通常是已压缩数据的 base64；约 683 KiB 的块在桌面 wasm 中压缩约 70 ms，同步占用页面主线程，收益不值得该停顿。

**代价 / 限制**：压缩和解压同步占用 wasm 主线程。配置改变后客户端要到下次 `node.info` 才更新发送策略；接收方总接受两种形式，因此不影响收取。hub 和网络路径观察者看得到大小，压缩大小也反映内容的可压缩程度；能影响会话文字并观察大小的人原则上可能获知同一消息内的其他文字。每消息独立、无共享字典和小消息不压缩只能缓解，残余风险已知并接受。dev-server 预览已有在 Noise 内 gzip 响应体的行为，具有相同性质（architecture.md § 5.6）。旧内层格式不互通，daemon 和客户端必须一起更新。

---

## ADR-79 镜像：会话归项目所在的节点，agent 来自别的节点，工具在项目那边执行

**状态：已决定，已实现。** 功能在界面和文档里叫「镜像」；协议、配置、CLI 和数据库里的名字是 `mirror`。第 8 条由 [ADR-83](#adr-83-镜像的-auto-模式项目节点按连接信任源节点上-agent-自己的审查器) 修订。

- **已有的代码**：两个节点之间的协议、两侧的 daemon、三种 agent 的对接层、`anycon mirror` 这组命令和 Web 的入口。威胁模型因此变了，架构、隐私文档、两份 README 和 `SECURITY.md` 已经一起改（见「代价 / 限制」末尾）。实现到哪了、验证到哪了见 [spec/daemon.md § 29.12、§ 29.13](spec/daemon.md#29-镜像)。

**背景**：项目在一台机器上，agent 装在另一台上。典型情形是 Windows 上的项目要用那边的工具链构建和测试，而 Claude Code 只装在、或者只登录在另一台机器上。现有的三条路都要求项目所在的机器自己有 agent：直接在它上面开会话；Twin 连接（[ADR-56](#adr-56-twin-可以使用别的节点daemon-作为受限设备配对范围由被使用的节点定)）是让被使用的节点上的 agent 干活；`anycon mcp --node`（[ADR-49](#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)）驱动的也是那个节点上的会话。

要定的是：agent 的模型那一半和工具那一半分在两台机器上时，会话归谁、工具在哪里执行、审批由谁把关，以及它怎样不变成 [ADR-34](#adr-34-web-ui-是开发者客户端体验对齐-claude-桌面版每个会话可以有自己的-worktree) 否掉的远程 shell。还有一条：每种 agent 自带的工具都不一样（Claude Code 是 `Read` / `Edit` / `Bash`，Codex 是 `shell` / `apply_patch`，ACP 的 agent 各有各的），这件事不能只对其中一种成立。

下面用 A 指有 agent 的节点（源节点），B 指有项目的节点（镜像节点）：B 上出现的是 A 的 agent 的一个镜像。

**决定**：

1. **会话归 B，agent 进程在 A。**
   - B 的 daemon 拥有会话：会话记录和历史、工作目录和 worktree、权限请求、审计都在 B，和本机 agent 的会话一样。
   - A 只跑模型那一半：拉起 agent 进程，把它的事件流交给 B。agent 对文件和进程的操作不在 A 上执行，转给 B，由 B 的 daemon 在这个会话的工作目录里执行。
   - 在客户端看来，这是节点 B 上的一个普通会话，agent 选的是「Claude Code · A」。diff、同步 base、PR 状态、文件浏览、搜索都是 B 的 daemon 对自己的目录做的，不用改。
2. **B 的 daemon 持有一个设备身份，作为 A 的一台受限设备。** 这条关系叫「镜像连接」，形状照 ADR-56 的 Twin 连接：不新增节点对节点的通道，握手、重连、吊销、审计是已有的设备那一套，流量经 hub，是 E2E 的密文。
   - 设备种类是 `mirror`（`DeviceKind` 新增的值）。一个节点一个身份，独立的密钥，存在 B 的数据目录里，只有 daemon 进程读。不复用 B 的节点密钥、Twin 设备身份和 B 上 CLI 的身份。
   - 方向是「使用别人的那一方当设备」：B 用 A 的 agent，所以 B 是设备、A 是节点。B 对 A 发请求（拉起、发消息、答复、取消、改设置）；A 把事件流和要执行的操作作为通知推给 B，B 用请求交回结果。这一来一回和 `permission.request` / `permission.respond` 是同一种形状。
   - 单向、逐对：B 能镜像 A 的 agent，不等于 A 能镜像 B 的。
3. **只能由人建立，B 这一侧远程建立要主人确认。**
   - A 生成一个只接受 `mirror` 种类的 16 位短码，经 E2E 交给 B，B 的 daemon 用它走短码配对（[ADR-29](#adr-29-短码不经过-hub)）。在一台同时和 A、B 配过对的设备上做，或者在两台机器的本机 CLI 上各敲一条命令。
   - 经已配对设备让 B 建立连接，要带 B 的节点口令（[ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认)）；在 B 的本机 CLI 上不用。
   - 建立和吊销时，两边各自给已配对设备发安全事件并写审计。
4. **A 上：范围由源节点定，按设备种类限制。**
   - `mirror` 设备只能调一张白名单（读镜像状态和 `mirror.*`），收到的通知只有它自己那些运行的事件和要执行的操作。名单之外一律 `forbidden`，新增的方法和通知缺省不在名单里。
   - 每条连接一份范围，存在 A、由 A 执行：哪些 agent 可以被镜像（缺省一个都不给，逐个打开）、允许的模型、同时几个进程、每天几轮、暂停。给人留 `sessions.max_concurrent` 名额的规则同样适用。
   - A 为每次运行记一行：运行 id、请求方、agent 自己的会话 id。续接只认这一行。B 给的是运行 id，不是 agent 的会话 id。
5. **工具是一组不分 agent 种类的「工作区工具」，由 B 定义和执行。**
   - 七个：读文件、写文件、改文件（按原文替换）、按名字找文件、搜内容、看改动（只读的 diff）、执行命令。名字、参数、给模型看的说明和结果都由 B 给，随拉起请求交给 A。
   - 模型的一次工具调用就是 B 上的一次操作：一次往返、一次审批、一条事件。改文件在 B 上读、替换、写回，是原子的。
   - B 不知道对面是哪种 agent。三种 agent 用的是同一组工具，接一种新的 agent 不用改 B。
6. **每种 agent 的对接层在源节点的 adapter 里，都走同一种接法。** 关掉 agent 自己的文件和命令工具，经 MCP 把第 5 条的那组工具给它。对接层要做的只是这种 agent 怎么拉起、怎么关内置工具、怎么挂 MCP。
   - 要支持的是 Claude Code、Codex、OpenCode，A 和 B 各自可以是 macOS、Windows、Linux。Claude Code 的内置工具能关干净；Codex 的 `apply_patch` 关不掉，靠它自己的只读沙箱挡住；OpenCode 在配置里关（[spec/daemon.md § 29.4](spec/daemon.md#294-a-上各种-agent-怎么对接)，验证到哪了见 § 29.13）。
   - 一种 agent 能不能被镜像由它的 adapter 声明。条件是它对文件和进程的操作能全部改道，而且实测过；保证不了的不能被镜像。
   - 被镜像的 agent 进程碰不到 A 的文件和 shell：cwd 是 A 的数据目录下这次运行专用的空目录；不跑 A 上的 hooks；不加载对接层之外的 MCP server。Claude Code 的内置工具用允许表，只留子 agent 和提问两个。
   - B 的环境说明和项目里的说明文件（`CLAUDE.md`、`AGENTS.md`）由 B 读出，随拉起请求交给 A，追加到系统提示。
7. **B 上：文件工具只在会话的工作目录里，命令没有沙箱。**
   - 文件工具连读也不出会话的工作目录，任何权限模式下都一样；`.git` 里面的不读也不写。看改动的工具另外读得到当前提交的 git 历史：它从当前提交和所给提交的共同祖先比起，只在别的分支上的内容出不来。路径复核用关联项目和 worktree 的同一套（逐段不跟随符号链接；Windows 上对句柄复核，[ADR-42](#adr-42-windows命名管道job-object计划任务)）。
   - 命令在会话的工作目录里、用这台机器的 shell 执行（Windows 上是 PowerShell），放进 Job Object 或进程组，带超时和输出上限，环境和本机 agent 进程拿到的一样。命令能做的事不受工作目录限制，和本机 agent 的 shell 一样没有沙箱。
   - 每条命令是一个新进程，跑完才返回，不保留上一条的目录和变量。没有后台命令。
8. **放行和审批由 B 决定，不看 A 怎么说。**
   - 每一次工具调用到了 B，B 按这个会话的权限模式自己判断：读和搜索直接执行；写、改和命令按模式放行，或者发 `permission.request` 给 B 的已配对设备，等人答复后才执行。agent 自己的审批在 A 上一律放行或关掉。
   - 模式是 B 给镜像 agent 定义的一小组，对所有种类的 agent 都一样：都问；改文件自动、命令问；全部自动。最后一个是危险模式，受 `permissions.allow_dangerous_modes` 约束。它们经 `agent.list` 告诉客户端（[ADR-24](#adr-24-客户端不内置任何-agent-知识)）。
   - 第一步没有计划模式，也没有带 `unattended` 标记的模式，所以 Twin 不会选镜像 agent。
   - agent 自己的提问照常经事件流变成 B 上的权限请求，答复转回 A。
9. **会话历史里的工具调用以 B 执行的为准。** 工作区工具的 `tool_call` / `tool_result` 事件由 B 在收到调用和执行完成时自己生成，diff、退出码、截断都是 B 的事实；A 的事件流里同一批调用的条目丢掉。B 执行的每一次调用都进 B 的审计：工具种类、会话、放行的来源，不含内容。
10. **两个机器级硬关**，都热加载，远程关掉自由、重新打开要节点口令（ADR-75）：
    - A 的 `[mirror] source`：这台机器的 agent 让不让别的节点镜像。
    - B 的 `[mirror] target`：这台机器执不执行镜像 agent 的操作。
    - 缺省都是 `true`：没有连接、范围为空时什么都不会发生。
    - 另有 `[mirror] shell` 选执行命令用的 shell，缺省自动。
11. **hub 不参与内容。** 它接受 `mirror` 种类的设备，配对、认证、路由和别的设备一样。多看到的元数据是「B 的这台设备和 A 配了对」，以及两者之间每条消息的大小和时间。

**修订的旧决定**（实现时生效）：

- [ADR-1](#adr-1-定位连接层不是开发环境)、ADR-34 的「不做远程 shell」和 daemon.md § 1 的「daemon 不做终端、文件编辑」收窄为：不给已配对设备直接执行命令或改文件的入口；daemon 只为它自己拥有的会话、在它自己的放行和审批之后，执行镜像 agent 的操作。Web 里仍然没有终端面板。
- [ADR-47](#adr-47-acp-adapter每个-agent-一个-adapter一个进程服务它的所有会话) 第 4 条对本机的运行不变：ACP 的 `fs` / `terminal` 能力仍不声明。被镜像的运行声明它们，请求转给 B。
- [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 12 条的「daemon 之间默认不通信」多一种由人建立的连接。
- [ADR-43](#adr-43-远程修改节点配置白名单安全相关的只能收紧) 的白名单多两个键：`mirror.source`、`mirror.target`。

**原因**：

- **会话归 B**：worktree、diff、同步 base、预览、附件、审计都按「工作目录在本机」写。归 B 这些不用动；归 A 每一项都要代理到 B，B 暴露的就是裸的读写和执行。
- **工具定成统一的一组，由 B 执行**：要支持的三种 agent 实测下来都只能靠「关掉内置工具、换成 MCP 工具」接上（§ 29.4）。既然模型面前的工具本来就要换，就换成同一组：一次调用对应 B 上的一次操作，审批卡片和历史是整齐的，改文件是原子的，B 能自己记下完整的工具事件。
- **审批放在执行的那台机器上**：A 可能被入侵，A 上的模型可能被注入。约束在 A 的 agent 上是护栏，约束在执行操作的 daemon 上才是边界，和 ADR-56 在 B 上强制白名单是同一条理由。实测也说明 Claude Code 对 MCP 工具的询问不能当边界用：问不问随模式和放行规则变（§ 29.4），Chrome 的 MCP 工具有不询问就执行的记录（`crates/adapters/src/claude_code/README.md`）。
- **同一张放行表对所有 agent 成立**：工具是 B 的，给人看的 diff 和命令行也都是 B 自己要执行的东西。
- **它不是 ADR-34 否掉的远程 shell**：那一条的理由是「已配对设备能直接执行命令就绕过了审批」。这里发起操作的是 agent，每一个都过 B 的放行规则和审批，和本机 agent 的工具调用是同一道门。已配对设备仍然没有执行命令的方法。
- **用设备身份，B 当设备**：hub 的路由不用改。adapter 的接口（拉起、发消息、答复、取消、改设置）几乎都是 B 发起、等结果的调用，B 当设备时它们就是普通的请求。
- **独立的种类和密钥**：A 靠种类限制方法；吊销镜像不该连带吊销 B 的 Twin 或 CLI。
- **远程建立要 B 的节点口令**：一台没装 agent 的节点，今天任何已配对设备都没法在它上面执行命令。镜像连接给它加上了这条路，和「新增 agent 只能在机器上配」（ADR-75）是同一类放宽。
- **A 上不让 agent 碰本机**：B 的项目内容会进入 A 上的 agent 进程，里面可能有提示注入。agent 没有能碰 A 的工具，注入就落不到 A 的文件和 shell 上。所以「全部改道」是被镜像的条件，不是尽量做到。 **Codex 是带着一个缺口放开的**（2026-12-09 定）：它的 `view_image` 能读 A 磁盘上的图片，关不掉（[spec/daemon.md § 29.4](spec/daemon.md#294-a-上各种-agent-怎么对接)）；别的本机读写和执行都挡住了。
- **续接只认 A 自己的记录**：否则 B 可以拿别的会话 id 让 A 续接它自己的对话，读到 A 的会话内容。
- **历史以 B 执行的为准**：B 上发生了什么，不该取决于 A 报不报。
- **文件工具不出工作目录**：本机 agent 靠自己的权限流程管项目外的读写，这里没有那一层。

**否掉**：

- **把接口定在文件和进程这一层**（读文件、写整个文件、起进程、读输出……），工具语义留在 A 的对接层里：它的好处是 agent 自己的「工具在别处执行」的协议能直接转接上来（Codex 的 `exec-server`、ACP 的 `fs` / `terminal` 客户端能力），B 要实现的也更少。但这两种协议都用不上（见下两条），三种 agent 走的都是工具替换；而这一层的代价是实在的：一次改文件要先读后写两次往返，一个补丁拆成好几次操作、好几次审批，B 没法自己生成完整的工具事件。以后要接一种靠自己的协议交出文件和进程的 agent 时，再在工作区工具之外加这一层的操作。
- **B 上为每种 agent 各实现一套工具**：B 要认识每一种 agent，每接一种、每次 agent 改工具都要升级 B；把关的一侧的面随之变大。
- **用 Codex 的 `exec-server`**，不管是在 B 上直接跑它，还是在 A 上起一个说这种协议的转接进程：它标着实验性，方法和字段会变；在 B 上跑还要在 B 上装 Codex，而且不经过 B 的放行和审批。
- **靠 ACP 的 `fs` / `terminal` 客户端能力接 OpenCode**：实测它不用这两组能力，声明了也照样在本机读写和执行。
- **会话归 A，工作目录在 B**：见原因。
- **把仓库镜像到 A，改完把分支推回 B**（git bundle 经 blob 通道）：agent 的原生能力都在，B 上不执行任何东西；但不能在 B 的工具链上构建和测试，未跟踪的文件也过不来。
- **把 B 的目录网络挂载到 A，再关联成项目**：今天就能用，同样跑不了 B 的工具链，还要求两台机器能直连。
- **用 agent 自己的审批给操作把关**：见原因。
- **A 当 B 的设备**：B 对 A 的拉起、发消息、改设置都要做成「通知加回执」，反着的调用比现在的方向多。
- **复用 `twin` 种类或 Twin 连接**：信任方向相反（Twin 连接是 A 的判断用 B 的 agent 和项目），白名单也不同。
- **给已配对设备一个通用的执行命令方法**：ADR-34 的理由不变。
- **B 把 agent 的续接句柄存下来，续接时交回 A**：见原因。
- **B 判断一条命令是不是只读的，只读的不问**：要在 B 上维护一张按 shell 和系统分的「安全命令」表，判断错了就是不经审批的执行。
- **第一步就支持 Claude Code 的计划模式**：实测里模型把计划文件经写文件的工具写到了 CLI 在 A 上的计划目录路径，`ExitPlanMode` 的输入是空的（§ 29.4）。要先解决计划文件放在哪。

**代价 / 限制**：

- **威胁模型变了**，三处：
  - B 的 daemon 现在会执行别的机器上的 agent 发来的文件写入和命令。A 被入侵、A 上的模型被注入，都能在镜像会话里发起任意操作。上限是 B 上这个会话的权限模式、B 的已配对设备的审批、文件工具的工作目录边界。命令一旦放行，以 B 的 daemon 用户身份执行，没有沙箱，和本机 agent 一样。
  - B 的项目内容（读过的文件、命令输出、项目说明、用户消息）会到 A：在 A 的 agent 进程里，在 agent 自己写在 A 磁盘上的会话记录里，并经 A 的登录凭证发给模型提供方。经 hub 的仍是密文。
  - A 把自己的额度给了别的节点用。B 被入侵时，能在 A 给这条连接的范围里消耗它，并让 A 上的 agent 进程处理任意提示；这个进程没有能碰 A 的文件和 shell 的工具。
- A 上的本机进程能冒充对接层，给一个正在跑的镜像会话发操作（本机 socket 的权限是本机用户的，[ADR-27](#adr-27-本机-cli-走-unix-socket)）。这些操作到了 B 同样要过 B 的放行和审批。
- **模型用的不是它自己的工具**：三种 agent 面前都是 B 的那一组。Codex 平时靠命令读文件和搜索、靠 `apply_patch` 改文件，换成这一组之后表现会不会变差，没有评估过。
- **Codex 的隔离靠它自己的沙箱**：`apply_patch` 关不掉，A 上「碰不到本机的文件」对 Codex 是只读沙箱保证的，不是把工具拿掉保证的。
- 每次工具调用多一次经 hub 的往返。hub 不可达时，同一个局域网里的两个节点也用不了。A 离线，镜像会话就停在那里，等 A 回来再续接。
- agent 的一部分原生能力用不上。对 Claude Code：文件检查点和文件回退（[ADR-74](#adr-74-会话回退保留原事件以-agent-原生检查点为准)）、计划模式、后台命令、项目里 `.claude/` 的设置、hooks 和 skills、图片附件的原生输入（改走 [ADR-44](#adr-44-非图片附件落到会话工作目录) 的落盘路径）。分叉和原生会话导入第一步不做。
- agent 的系统提示里，平台和工作目录写的是 A 的。靠追加的环境说明纠正，模型仍可能写出 B 的 shell 不认的命令。
- 每种 agent 各要一层对接和一轮实测，而且和它的版本耦合。Claude Code 的行为是在 2.1.332 上测的，Codex 是 0.171.0，OpenCode 是 1.19.6。被镜像要有版本门槛和真实 agent 的测试。
  **2026-12-22 修订**：Codex 和 OpenCode 去掉版本门槛。按实测过的版本放行，用户一更新就用不了镜像（Codex 几天就发一版）。改为只靠每次拉起时核对实际生效的配置（[spec/daemon.md § 29.4](spec/daemon.md#294-a-上各种-agent-怎么对接)）。代价是 Codex 的新版本加了能碰本机的工具、又用的是新开关时，核对发现不了，A 上剩下的保护是它自己的只读沙箱。OpenCode 的权限是缺省全部拒绝，新工具也在拒绝的范围里；它的代价是命令或配置格式变了的版本会显示成能被镜像、到拉起时才被预检拒绝。OpenCode 只支持 2.x，跟着最新版本走：1.x 和 2.x 的命令、配置格式、权限模型都不同，同时支持要写两套对接，所以 1.x 的那一套去掉了，1.x 就属于「到拉起时才被拒绝」的情况。Claude Code 的最低版本不变。
- 两处新的权限面：A 上按 `mirror` 种类的白名单（每个方法、每个通知都要有被拒绝的测试，同 Twin 设备），B 上工作区工具的路径边界和放行逻辑。后者出错就是写到工作目录之外；Windows 上打开文件有一个很短的残余窗口（ADR-42）。
- 每个镜像节点在 hub 上多一台设备、一条连接，`multi` 模式下占它所在账号的配额。一个镜像节点身份只属于一个账号。
- 实现时要同时改 [architecture.md § 2.2 / § 4 / § 5.6](architecture.md#56-威胁模型)、`docs/privacy.md` 和 `docs/privacy.zh-CN.md`、两份 README 的隐私要点、`SECURITY.md`、daemon.md § 1 和 § 16、[roadmap.md](roadmap.md) 的「明确不做」。

---

## ADR-80 本地直连：Web UI 经回环地址直接连本机的 daemon

**背景**：Web UI 和 daemon 之间的每一条消息都经 hub 中继（[ADR-5](#adr-5-会话历史存-daemonhub-只中继)），浏览器和 daemon 在同一台机器上时也一样：数据先出公网到 hub，再回到同一台机器。在 daemon 所在的机器上用 Web UI 是最常见的用法之一，这一圈往返只带来延迟。路线图里的 P2P 直连（WebRTC）能一并解决局域网和打洞，但要在 daemon 里加 WebRTC 栈、ICE 和 TURN。同机这一种情况不需要这些：浏览器可以直接连回环地址。

**决定**（细节见 [protocol.md § 12](protocol.md#12-本地直连)、[spec/daemon.md § 28](spec/daemon.md#28-本地直连)、[spec/web.md § 15](spec/web.md#15-本地直连)）：

1. **入口是节点设置里的「本地直连」**。点击后 Web 调 `node.direct_open`：daemon 在 `127.0.0.1` 上开一个 WebSocket 监听，绑好之后才返回 `{ port, expires_at_ms? }`。Web 拿到端口立即连 `ws://127.0.0.1:<port>/v1/direct`，不固定等待。
2. **端口从 18900 起依次尝试**：被占用就试下一个，范围是 18900–18909，实际端口由 daemon 返回。范围固定是因为 hub 的 CSP 要逐个列出允许的目标（第 8 条）。
3. **试用窗口 5 分钟，握手成功就转为常开**。窗口里没有任何设备从回环完成 Noise 握手，daemon 关掉监听；有设备握手成功，daemon 取消超时、把 `[direct] enabled = true` 写进配置，重启后自动重新监听。探测失败时 Web 调 `node.direct_close { trial_only: true }` 关掉还在试用的监听，不等超时。
4. **开窗口不要主人确认，转为常开靠握手本身证明**。任何已配对设备都能开 5 分钟的窗口：监听只绑回环、只认已配对设备的静态公钥，远程设备开了也连不上，到时间自己关。能从回环完成握手，说明持有这把设备私钥的浏览器就在节点本机，所以不需要节点口令（[ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认)）。关闭是收紧，任何已配对设备都能关（`node.direct_close`），机器上用 `anycon config set direct.enabled false`。`direct.enabled` 不进 `node.set_config` 的白名单：打开只能走第 1 条的流程。开窗口、转为常开、关闭都进审计；转为常开和关闭通知所有已配对设备（`node.security_event`）。
5. **浏览器这边单独记一个直连标记**。握手成功后，这个浏览器在 IndexedDB 里给这台节点记下「用直连」和端口；「退出并移除本设备」时一起清掉。**只有带标记的浏览器才会去连回环地址**，没有标记的浏览器永远不探测。同一台机器上的另一个浏览器要自己点一次按钮：端口已经开着，只做探测和记标记。节点关掉了直连（`node.info` 里没有 `direct`）或用户在这个浏览器里关掉时，清掉标记；连不上不清标记。
6. **直连上跑的是同一套协议**。WebSocket 里是和经 hub 相同的外层信封，只有 `handshake`、`data`、`notify` 三种；握手是 [protocol.md § 4.2](protocol.md#42-重连握手) 的 Noise IK，浏览器用这台节点的静态公钥发起，daemon 按信封 `from` 里的设备 id 取登记的公钥做 responder。认证靠已配对设备的密钥，没有 token；`from` 冒充别的设备，握手直接失败。连到了别的 daemon（端口上是另一台节点）时握手同样失败，不会串台。
7. **每台设备在 daemon 上同时只有一条 Noise 会话**：谁最后握手成功，这台设备的消息（含 `notify`）就走谁的连接，另一条作废。直连建立后，这台节点的 RPC、事件和通知都走直连。回退是自动的，只发生在带标记的浏览器上：
   - 页面加载时先连直连；连不上（回环上被拒绝是立刻的，另设 2 秒超时）就马上经 hub 握手，不等重试。直连中途断开同理。
   - 回退之后在后台重试直连 3 次（间隔 5 秒、15 秒、45 秒），成功就切回直连；都失败就停止重试、留在 hub，标记保留。
   - 同一台节点同一时刻只有一个握手在途（直连或经 hub）：两个都到了 daemon 的话，后到的会顶掉先建立的会话。
   - 停止之后只在这些时候再试一轮：页面重新加载、页面从后台回到前台、hub 报告这台节点重新上线、`node.info.direct.port` 变了、用户在节点设置里再点一次「本地直连」。
   - 切换通道和一次重连一样，按 seq 补事件。同一设备的新会话（直连或经 hub）顶掉旧的直连时，daemon 以 `4001 superseded` 关掉旧的直连 WebSocket。
8. **浏览器到 hub 的 WebSocket 不留**。这个浏览器配对的每一台节点都走直连时，Web 关掉到 hub 的 WebSocket；有任何一台需要 hub（没开直连、回退、离线等它上线）时再连上。几件原来依赖这条连接的事改成：
   - **通知**：daemon 把 `notify` 发到这台设备当前的通道，直连期间 hub 收不到通知，也就不发 Web Push；页面关了、直连断了，daemon 的通知重新经 hub，离线推送照常。
   - **device token 轮换**：到期（[web.md § 6.4](spec/web.md#64-连接状态机每个节点)）时临时连一次 hub，轮换完再关。
   - **在线状态**：直连期间，hub 和其他设备看到这个浏览器离线。节点是否在线以直连本身为准。
9. **hub 的 CSP 放开回环的这 10 个端口**：`connect-src 'self' ws://127.0.0.1:18900 … ws://127.0.0.1:18909`。hub 的改动只有这一处，hub 不知道哪台节点开了直连。
10. **监听端的规则**：只绑 `127.0.0.1`；`Origin` 必须等于 `hub.url` 的 origin，`Host` 必须是 `127.0.0.1:<监听端口>`（防 DNS 重绑定），路径必须是 `/v1/direct`，否则在升级前回 403；握手完成之前不发送任何数据；未完成握手的连接最多 8 条、10 秒内握手不完就断。
11. **界面上只有一个直连图标**。这台节点当前走直连时，在线状态旁边显示直连图标（说明文字「这台节点的数据经本机回环传输，不经 hub」）；经 hub 时什么都不显示，没有「直连不可用」这样的中间状态。节点设置里的开关显示节点是否开启了直连、这个浏览器是否在用。

**原因**：

- 同机是能用最少的东西解决的一种情况：一个回环监听加上已有的 Noise IK，不需要新的密码学，也不需要 hub 配合。
- 认证沿用已配对设备的密钥，[ADR-27](#adr-27-本机-cli-走-unix-socket) 否掉「daemon 开本机 HTTP 端口」时的理由之一「要处理 token」不成立了；另一个理由「暴露面更大」仍然成立，所以缺省关闭、要人点了才开，并且握手之前什么都不回。
- 直连是为了快，所以建立之后不保留经 hub 的第二条通道，也不留空闲的 hub WebSocket：两条通道并存要处理事件发往哪一条、谁的 seq 算数，换不来任何好处。
- 标记记在浏览器里，是因为「这个浏览器和节点在不在同一台机器」只有试过才知道，而且每个浏览器各不相同；不带标记就不探测，手机和别的机器上的浏览器不会无故弹「访问本地网络」的权限框。

**否掉的方案**：

- **固定单个端口**：CSP 最紧，但端口被占用（或者同一台机器上有第二个 daemon）时直连就用不了。
- **CSP 放开 `ws://127.0.0.1:*`**：端口可以任意选，但被 prompt 注入的页面能连本机回环上的任何 WebSocket 服务，比 10 个端口宽得多。
- **所有浏览器自动探测回环**：不用点按钮，但每个浏览器、每台设备都会弹权限框或者白白失败一次。
- **daemon 给回环端口配自签证书走 `wss`**：浏览器不信任自签证书，要用户装根证书。
- **直连期间保留空闲的 hub WebSocket**：通知、token 轮换、吊销和停用的提示都不用改，但这条连接本身没有用处；用户要的是直连之后不再依赖 hub。
- **现在就做 WebRTC**：一次解决同机、局域网和打洞，但工作量大得多，仍在路线图上；这一条的传输层抽象（hub 中继 / 直连）以后可以复用。

**代价 / 限制**：

- 只对「浏览器和 daemon 在同一台机器」有用（用 `ssh -L` 把端口转到本机的情况也算）。局域网里的其他设备用不了：https 页面连 `ws://192.168.x.x` 会被浏览器按混合内容拦掉。
- 页面本身、登录、设备列表、配对和接入仍然来自 hub；断网时 hub 的页面打不开，直连不等于离线可用。Web UI 的代码仍由 hub 下发（[ADR-32](#adr-32-如实声明web-客户端代码由-hub-下发)），信任前提不变。直连期间 hub 看不到这台节点和这个浏览器之间流量的大小和时序，也看不到这个浏览器在线。
- daemon 多了一个回环上的 TCP 监听：本机的任何进程（包括其他系统用户的进程）都能连到它，Unix socket 的 0600 权限挡不住这一条路。没有已配对设备的私钥过不了握手，暴露的是握手之前的解析代码。本机进程也可能抢先占住 18900–18909 里的端口（Windows 上还能和 daemon 共用同一个端口），浏览器的直连就连到它那里：握手不会成功，结果只是直连用不了、回退到 hub。
- CSP 的防外发性质弱了一点：页面多了 10 个能连的目标，都在本机回环上。
- hub WebSocket 关着时，浏览器收不到 hub 发的 `4004 revoked` 和 `4006 suspended`。只在 hub 上吊销这台浏览器（管理控制台、只做了 `DELETE /api/devices/:id` 这一半）挡不住它的直连，要在节点上吊销（`node.revoke_device`，Web 的设备列表本来就两步一起做）；hub 停用账号也不影响已经建立的直连。两者都要求对方已经在节点那台机器上、持有设备私钥。
- 从局域网 http 地址打开的 Web UI（[ADR-23](#adr-23-token-登录与局域网双-origin) 的第二个 origin）用不了直连：它的 origin 不是 `hub.url` 的 origin。
- 预览流量不走直连：预览页在另一个 origin 上，同机时可以直接打开 `localhost:<端口>`。
- 浏览器的行为没有全部实测（来自公开资料）：Chrome 对 https 页面连回环 WebSocket 会弹一次「访问本地网络」权限框；Firefox 按回环不算混合内容放行；Safari 多份报告说按混合内容拦掉。Web 不区分这几种失败的原因，一律按「连不上」处理（[web.md § 15](spec/web.md#15-本地直连)）。

**部分修订**：[ADR-27](#adr-27-本机-cli-走-unix-socket)「否掉」里的「daemon 开本机 HTTP 端口」：本机 CLI 仍然只走 Unix socket；本条另开的回环监听只给 Web UI 用，认证是 Noise，不是 token。

## ADR-81 手机会话页的输入框平时收成右下角的「＋」浮动按钮

**背景**：手机竖屏上，会话页底部一直摆着输入框（加上上面的后台任务 chip、提醒条），占掉屏幕高度的六分之一左右。手机上大部分时间是在看 agent 干活、翻消息，真正打字的时候少；输入框一直在，能看到的消息就少几行。

**决定**（细节见 [spec/web.md § 3.3](spec/web.md#33-手机-768px) 和 [§ 4.6「输入区」](spec/web.md#输入区composer)）：

1. **只在手机的会话页「聊天」视图上收起**。「手机」沿用 § 4.6 的定义（没有悬停，并且宽度 < 768px 或高度 < 480px，`useIsPhone()`）。平板、桌面、新建会话页、记一项、「待处理」和验收页里的「再改改」都不变；已归档的会话仍是「已归档」条，「改动」视图仍没有输入框。
2. **收起时是右下角一个圆形浮动按钮**（`composer-fab`）：56px（比 44px 的触控下限大一圈），强调色底、白色「＋」图标、带阴影；位置就是展开后输入框的右下角（离右边 16px、离底边 24px 加安全区）。有待审批横幅时横幅在输入区下面、贴着屏幕底边（安全区归它），按钮和展开后的输入框都离横幅上沿 24px：按钮不盖住横幅里的「查看」，展开 / 收回仍从同一个角长出、缩回。图标用「＋」而不是铅笔，虽然展开后输入框左边还有一个附件菜单的「＋」：这个按钮的意思是「新写一条」，和常见的浮动按钮一致。可访问名称「写消息」，`aria-expanded = false`。消息列表底部多留出按钮的高度，最后一条消息能滚到按钮上面；中间的内容从按钮下面滚过去。
3. **点了在原地展开成现在的输入框**：按钮的圆形从右下角放大成整宽的圆角输入框（位置、尺寸、圆角一起过渡，约 200ms，ease-out），里面的「＋」淡出，输入框内容随圆形放大露出来。内容不从透明淡入：输入框是在动画第一帧聚焦的，iOS Safari 不把聚焦时透明的输入框滚到键盘上面，它会一直被键盘盖着。系统要求减弱动画时直接切换。**输入框在同一次点击里同步聚焦**：iOS Safari 只在用户手势的同步调用里聚焦才会弹键盘，所以动画不能推迟聚焦：输入框在收起时也挂在 DOM 里（`display: none`），点击时先同步提交展开的状态再聚焦，不是动画结束后再挂载。
4. **什么时候收回去**：
   - 发送之后：收回按钮、收起键盘，让出屏幕看回复；要接着写就再点一次「＋」。
   - 草稿为空、没有附件、「＋」菜单和「⚙」弹层都没开着时，点到输入区外面，或者不是点出来的失焦（iOS 键盘上的「完成」、Tab 出去）。切到别的应用不算。
   - 收回是展开动画的反向。草稿里有文字或附件时一直展开，不会把写了一半的东西藏起来。
5. **进入会话页时**：草稿为空就是收起的；草稿里有东西就直接展开（不自动聚焦，不弹键盘）。要把内容放进输入框的入口（回退时把原消息填回输入框、命令面板等设 `focusToken` 的地方）照常展开并聚焦。
6. **运行中也只有「＋」**：要停止先展开输入框，用里面的「停止」。
7. **输入框上面那一行**（后台任务 chip、「完成后提醒」条）收起时照样显示，浮在按钮左边（带底色和阴影），不跟着输入框一起藏。消息流的「↓」浮标挪到按钮那一行上面。审批横幅在输入区下面（见第 2 条）。

**原因**：

- 手机上看的时候比写的时候多，把一直占着的输入框换成一个按钮，平时能多看几行消息；要写的时候多点一下。
- 失焦就收、有草稿就不收：不会出现「写了一半找不到了」，也不需要专门的收起按钮。
- 聚焦必须在点击的同步调用里，这是 iOS 弹键盘的硬约束，决定了实现上输入框一直挂着、只改外观。

**否掉的方案**：

- **加一个设置项让用户选「一直显示 / 收起」**：多一个开关要维护两套布局，先不做；用起来不顺再说。
- **向下滚动时自动隐藏输入框、向上滚动时出现**（很多聊天和浏览器的做法）：agent 在输出时消息流自己在滚，输入框会跟着闪；手指稍微一动它就出来又藏回去。
- **只缩成一条更矮的单行输入框**：省下的高度有限，和现在差别不大。
- **运行中在「＋」旁边多露一个「停止」**：停止随时够得着，但底部又多一个按钮；停止不常用，先展开再停只多一下。

## ADR-82 流程：块结构的多 agent 编排，由人保存、daemon 确定性执行

**状态：第 1、2、3 期和第 4 期的第一部分已实现**（第 2、3 期写规格时定下来的细节见文末「第 2 期的实现修订」「第 3 期的实现修订」）。分四期落地（第 14 条）。当前行为见 [spec/daemon.md § 30](spec/daemon.md#30-流程)，客户端入口见 [spec/cli.md](spec/cli.md)、[spec/sdk.md](spec/sdk.md) 和 [spec/web.md § 17](spec/web.md#17-流程)。第 3 期的规格在 [spec/daemon.md § 30.21](spec/daemon.md#3021-并行)。第 4 期拆成两部分：远程 `check` 已实现（[ADR-85](#adr-85-远程检查流程的-check-步骤可以在另一台节点上执行)），远程 `agent` 步骤之后再定。

**已被 [ADR-89](#adr-89-会话里的-agent-可以替用户派发清单项开始流程运行) 部分修订**：第 9 条里「开始运行只由人做，CLI 在 anycon 拉起的 agent 里拒绝执行」改为：会话里的 agent 可以替在那个会话里发消息的人开始运行（`anycon flow run`），节点检查那一轮是人开的。保存、修改、删除流程，恢复、取消运行，改上限，答复 `gate`，仍然只由人做。

**背景**：Twin（[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)）已经能让同一项反复派发：最多 20 次，每次带上之前各次的结果，由分拣决定接着派还是结束（[spec/daemon.md § 26.4](spec/daemon.md#264-一次唤醒分拣然后执行)）。但「一个 agent 规划，另一个实现，第三个审查，没通过就再改，直到验证通过」这样的事它做不了，缺四样：

- **代码不累积。** Twin 的每次派发都是从 base 新开的 worktree 和分支（[§ 22](spec/daemon.md#22-派发)），下一次看不到上一次的改动。
- **只有一个角色。** Twin 的范围里只有一组 agent、模型和权限模式（[§ 26](spec/daemon.md#26-twin)）。
- **什么时候算做完不由用户定。** 分拣的模型从固定的几个动作里选，主要依据是 agent 自己写的收尾报告，没有地方写「测试通过才算完」。
- **先后顺序不由用户定。** 每次唤醒对每一项只选一个动作，表达不了「先规划、再实现，审查不过就回去改」。

这四样补不进「一次判断调用、每项选一个动作」的形状。要加的是一份由用户定的、多步的、带循环的做法，也就是多 agent 编排。它和几条已有的决定冲突：路线图「明确不做」里的通用多 agent 编排框架（ADR-1、[ADR-49](#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)）；ADR-54 之后 daemon 上只有 Twin 一个调度者；[ADR-34](#adr-34-web-ui-是开发者客户端体验对齐-claude-桌面版每个会话可以有自己的-worktree) 的每个 worktree 只属于一个会话，以及它的「daemon 不执行仓库里定义的脚本」。所以要定的是放开到哪里、哪些不放。

**决定**：

1. **三个对象：目标、流程、运行。**
   - **目标**就是清单项的标题和正文，不新增「项目」一类的容器（`project` 在协议里已经指 workspace 下的文件夹）。
   - **流程**（标识符 `flow`）是「怎么做」的定义：一份 JSON，类型在 `crates/protocol`，按节点存在 daemon 的 SQLite 里。流程里有人写的提示，是内容：经已有的 E2E 通道读写，hub 不存、不解析。定义带格式版本；daemon 遇到不认识的构件或步骤种类就拒绝保存和运行，不跳过。
   - **运行**（`FlowRun`）是一个流程在一个清单项上的一次执行。运行总是挂在清单项上，没有项的入口先建一项；一项同时只有一个没结束的运行。运行派出的会话记在运行上，不占这一项 20 次派发的上限。
   - 不叫 workflow：事件流里 `task.kind = workflow` 已经指 agent 自己的多 agent 任务（[protocol.md § 6](protocol.md#6-会话事件)）。
2. **块结构，没有自由连线。** 流程由五种构件嵌套而成，嵌套深度有硬上限：
   - **顺序**：一步接一步。
   - **循环**（`loop`）：重复一个块，直到条件成立。必须写最多几轮。
   - **逐项**（`map`）：对一个列表的每一项执行同一个块，串行或并行。必须写最多几项。
   - **分支**（`choice`）：按条件走其中一个块。
   - **并行**（`parallel`）：几个块同时跑，都结束了才往下。

   没有跳转，也不能从任意一步连到任意一步。条件只有几种固定的比较（第 5 条），没有表达式语言。
3. **四种步骤。**
   - **`agent`**：用一个角色（第 4 条）开一个普通会话，发一条由 daemon 组装的消息，等这一轮结束。干活的仍然是普通会话，走 adapter，和人开的没有区别（ADR-54 第 4 条）。每次执行都开新会话，不续接上一轮的（ADR-54 第 4 条：会话用完即弃）；这一步需要的东西靠 worktree 里的代码和声明的输出带过去。
   - **`gate`**：停下来等人。可以是确认（继续 / 停止）、提问，或者把上游的一份输出交给人修改后放行（比如规划出的步骤清单）。它出现在「待处理」里，并发通知。
   - **`check`**：在运行的 worktree 里执行一条命令，带超时，看退出码。命令怎么定义见第 11 条。
   - **`judge`**：一次判断后端调用（[spec/daemon.md § 25](spec/daemon.md#25-判断后端)），不带 anycon 的任何工具；后端是 Codex 时，它在只读沙箱里仍能跑只读的命令（[§ 25.4](spec/daemon.md#254-威胁模型)）。输入是上游输出的摘录和一个问题，输出只能是这一步声明的几个值之一，外加理由。判断后端为它多一个位置（缺省跟随 `triage`），调用计入 `judge.daily_calls`。
4. **角色。** 流程里给步骤起角色名（规划、实现、审查……），每个角色对应一组 agent、模型、思考等级和权限模式，开始运行时可以换。
   - 权限模式不能是危险模式；缺省按 ADR-54 第 5 条选（agent 第一个带 `unattended` 标记的非危险模式）。
   - 节点上任何可用的 agent 都能担任角色。agent 没有无人值守的模式时，它的每个权限请求都等人。「不 push、不开 PR」按角色算（第 10 条）。
   - 内置模板里，审查的角色缺省选和实现不同的 agent；节点上只有一个可用的 agent 时用同一个，界面上写明。
5. **步骤之间传什么。**
   - **声明的输出。** `agent` 步骤可以声明输出字段，种类只有：给定取值的枚举、数字、有长度上限的文字、有条数上限的列表（条目是字段固定的对象）。daemon 在消息末尾要求 agent 用一个固定围栏的 JSON 块收尾，取最后一个完整的块，按声明校验。不合格就在同一个会话里再要一次；还不合格，这一次执行算失败（第 8 条），不猜，也不用部分结果。
   - **条件只认结构化的值。** `loop` 的结束条件和 `choice` 的分支条件只能是：某一步的某个枚举字段等于（或不等于）某个值、数字字段和常数比较、某个 `check` 通过或没通过，以及这些比较的「都满足」。
   - **文字只进下游的消息。** 步骤声明它要哪几步的输出，daemon 把它们作为带标签的段落接在消息后面，每行加 `> ` 前缀并写明是数据（[spec/daemon.md § 22.4](spec/daemon.md#224-交接经过和第一条消息) 交接之前各次报告的做法）。步骤自己的说明是流程里人写的固定文字，没有占位符，不做字符串替换。引用的是那一步最近一次执行的输出。
   - **一个例外：`map` 的条目。** 逐项执行时，当前这一项就是下游步骤要做的事，等于把上游 agent 的输出当成了任务。内置模板在它前面放一个 `gate`：人改过、放行之后的那一份在这次运行里不再变，后面的审查步骤对照的也是这一份。用户可以去掉这个 `gate`，保存时给警告，不拒绝。
   - **代码**按提交传（第 6 条）。
6. **代码怎么接力：worktree 归运行，每一步结束有一个提交。**
   - 一次运行一个主 worktree（并行的块另开，见下），由 daemon 建（ADR-34 第 2 条的做法），运行里的会话依次把它当工作目录；同一时刻一个 worktree 里只有一个会话。只有能开 worktree 的项目（`worktree_ready`）能运行流程。
   - 每个 `agent` 步骤结束时，工作区有没提交的改动，daemon 就把它们全部提交一次（包括没被忽略的新文件）：固定格式的提交信息，不调模型，不签名，不执行仓库的 hook。每次步骤执行记下它的输入提交和输出提交。
   - 步骤可以声明它的改动不保留（规划、审查这类只该读的步骤）：结束时 daemon 把工作区恢复到这一步开始时的提交，它改过的东西先存成一个不在分支上的引用。
   - 下一步从上一步的输出提交接着干。一步出错要重试时回到它的输入提交；出错那一次的改动先存成一个不在分支上的引用，不丢。
   - **并行**：每个并行的块从分叉点的提交另开一个 worktree，都结束后按书写顺序逐个合并回运行的 worktree。有冲突时，流程里声明了解决冲突的步骤就交给它，否则等人。
   - 运行结束时改动停在运行的分支上，验收看的是这条分支相对 base 的全部改动。归档或删除运行里的某个会话不处置这个 worktree：它归运行。运行结束之后它留在原地由人清理，按运行归档的操作以后再加。
7. **执行：状态都在库里，调度是确定性的。**
   - 运行和每一次步骤执行都落库：第几轮、第几次重试、状态、会话、输入和输出提交、声明的输出。调度只做一件事：事件进来（会话一轮结束、命令结束、人放行了、定时到了），按定义算出接下来该启动哪一步。daemon 重启后从库里接着算，不依赖内存里的状态。
   - 步骤的启动是幂等的：每次执行在运行里有一个序号，会话第一条消息的 `message_id` 由运行的 id 和这个序号算出来（[§ 27.4](spec/daemon.md#27-twin-连接) 远程派发的做法）。同一次启动被重新发出（daemon 重启、回执丢了）不会多开一个会话；第 8 条说的出错重试是新的一次执行，有新的序号，开新会话。
   - **定义按运行快照**：开始时把整份定义存进运行，之后改流程只影响新的运行。
   - 运行的状态：进行中、等人（停在 `gate` 上）、暂停、结束、已取消。它的会话在等审批时运行仍是进行中，清单项显示成等你。**暂停都带原因，都能恢复**：人暂停的、到了上限、预算用完、没有进展、出错重试用完、会话卡住、人接手了。
   - **「这一步结束了」和「验证通过了」是两回事。** 会话正常结束只说明这一步跑完了；通没通过只看 `check` 的退出码、声明的输出和 `judge` 的结果。agent 说自己做完了不是结束条件。
   - 运行结束不关闭清单项：这一项进「待验收」，`state` 仍然只由人设置（[§ 21.2](spec/daemon.md#212-todo)）。清单项的 `activity` 把运行算进去：进行中是 `working`，等人和暂停是 `waiting`，结束是 `review`，已取消的不算（取消是人做的决定，不用再提醒）；这一项上还有普通派发的会话时，两边按 [§ 22.3](spec/daemon.md#223-关联和-activity) 合并远程项的规则合起来（任何一边 `working` 就是 `working`，否则任何一边 `waiting` 就是 `waiting`）。「经过」里只记运行的开始、等人、暂停和结束，每一步的细节在运行自己的记录里。
8. **上限：每个循环都有界，最坏的派发次数能算出来。**
   - `loop` 和 `map` 必须写上限，所以任何流程最多派发多少次、最多同时几个会话，保存时就能算出来；保存和开始之前都显示给人。一次派发指一次 `agent` 步骤的执行，也就是一个会话。
   - 运行上另有人设的上限：总派发次数（缺省是算出来的最坏值，可以调低）和截止时间。节点上另有流程的每日派发上限，和 Twin 的 `daily_dispatches` 分开算，和 Twin 的范围一样存在库里、只由人改。同时在跑的会话受 `sessions.max_concurrent` 约束，并且总给人留一个名额。流程的定义和 agent 都改不了这些上限。
   - 到了上限是暂停，不是失败：由人决定加额度接着跑，还是停。
   - **等待不算一轮**：等并发名额、等 agent 的用量限额恢复，不计入循环的轮数，也不算出错。
   - **没有进展时提前停**，不调用模型：循环的一轮结束时，提交和上一轮结束时相同，并且让循环继续的那个输出和上一轮一字不差，就暂停，原因是没有进展。
   - 一步出错，按步骤上写的次数重试（缺省不重试），用完就暂停。会话在运行中 2 小时没有任何事件算卡住，同样暂停（沿用 § 26.4 的数值）。
9. **流程只由人保存；模型能影响的只有封闭的几处。**
   - 保存、修改、删除流程，开始、恢复、取消运行，改运行的上限，都只由人做：自报 `mcp` 的连接和 Twin 设备一律 `forbidden`，CLI 在 anycon 拉起的 agent 里拒绝执行（和派发一样，这是护栏，不是边界）。
   - **起草**：人用一句话描述，daemon 用判断后端生成一份定义，校验之后交给客户端显示，**不保存**；人看过、改过、点了保存才存在。
   - **内置模板**随 daemon 发布，只读，复制之后才能改。缺省的一个是「规划、实现、审查」，用它时人只需要写目标：

     ```text
     规划（角色：规划）              输出：步骤清单，每条写明做什么、怎么算做完
     等人：看过、改过这份清单再放行
     逐项（最多 12 条，串行）
       循环（最多 3 轮，直到「审查」的结论是通过）
         实现（角色：实现）
         审查（角色：审查）          输出：结论（通过 / 要改）和意见
     复查（角色：规划）              输出：结论（达成 / 还差）和说明
     ```

   - 运行当中，模型能影响走向的只有三处：声明的输出字段、`judge` 的取值、`map` 的条目。它不能加步骤、不能改结构、不能改上限。
10. **权限和对外的动作不变。**
    - 运行不能答复权限请求，anycon 不为它新增任何自动答复的路径（ADR-54 第 5 条）。无人值守靠 agent 自己的自动审批模式；审查器拒绝的动作、agent 仍然要问人的请求照常等人。
    - 「不 push、不开 PR」按角色算。agent 声明了 `no_push` 选项的角色缺省打开，改动停在分支上等验收，关掉它是人的明确选择。没有声明这个选项的 agent（现在只有 Claude Code 声明了，[§ 22.5](spec/daemon.md#225-不-push不开-pr)）也能担任角色，但要人在选它的时候明确确认这个角色没有这道护栏，和手动派发时必须明确传 `no_push: false` 是同一个做法。
    - 人在运行的会话里发了消息，就是接手：运行暂停，直到人恢复它（同 [§ 26.6](spec/daemon.md#266-你接手了)）。
    - 运行的会话和清单派发的会话一样注入生效的规则（[§ 23.5](spec/daemon.md#235-注入)）。
    - 运行做的每件事记审计，操作者是 `{ kind: flow, id: <运行 id> }`，不写标题、正文、提示和输出。
11. **`check` 的命令只能在机器上定义，流程里按名字引用。**
    - 命令经本机通道（本机 CLI）定义，按项目存在节点上，各有名字和超时；CLI 在 anycon 拉起的 agent 里拒绝定义和修改（护栏，不是边界，同 ADR-75 第 9 条）。流程里的 `check` 步骤只写名字；已配对设备能在定义好的名字里选，不能新建，也不能改命令。
    - 理由和 `agents.<id>.command` 留在机器上相同：[ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 第 1 条把「能留下一个与模型无关的持久后门的」配置留在机器上，第 10 条据此列出了 agent 的命令行。由 daemon 直接执行的 `check` 命令是同一类，不经远程设置，带节点口令也不行。
    - 命令的输出只取末尾一段（有上限），作为数据交给下游步骤。
    - 内置模板不带 `check`。要用测试把关，先在机器上给这个项目定义测试命令。
12. **和 Twin 的关系。** 运行是 daemon 上的第二个调度者，和 Twin 各管各的。
    - Twin 照常分拣普通的清单项。人在一项上开始运行就是接手：这一项的 `handler` 改成 `me`，Twin 不再碰它，直到人再交给它（同 § 26.6）。
    - 运行沿用 Twin 的约束：不能批准权限、危险模式不能选、给人留并发名额、卡住和出错重试用完就暂停并写明原因、可以一键暂停。
    - 运行只由人开始。让 Twin 的派发带上流程、让周期项用流程，等流程本身稳定之后再定。
13. **界面是一份缩进的步骤清单，不是画布。**
    - 流程显示成大纲，就是第 9 条里那个样子：每行一步，循环、逐项、分支、并行是带标题的缩进块。不拖拽、不连线、不写表达式，条件用下拉选。
    - 运行显示在清单项的详情里：同一份大纲加上每一步的状态，循环那一行写第几轮；点一步去它的会话页，等人的步骤进「待处理」，结束后进验收页。不新增页面类型。
    - 派发对话框多一个「用哪个流程」，缺省是「单次会话」，就是现在的行为。流程库是 Twin、规则那个区域的第三个标签，有自己的地址（[ADR-61](#adr-61-twin-和规则合成一个入口放在左栏底部待处理和清单放到节点过滤下面) 第 2 条）。
    - 界面文字只用「流程」「步骤」「运行」，不出现图、节点、边。分支、并行、逐项和 `judge` 收在「更多」里。
    - CLI（`anycon flow …`）和 TS SDK 有同样的入口。文案 en / zh。
14. **分四期，每期单独发布。**
    1. **串行的引擎**：存储和调度、`agent`、`gate`、顺序、循环、串行的逐项、声明的输出、角色、运行的 worktree 和提交、上限和最坏次数、缺省模板、只读的大纲和运行视图。单节点。这一期 Web 上只能用内置模板，开始时选角色和上限；自己写的流程经 CLI / SDK 以 JSON 保存。
    2. **路由和编辑**：分支、`judge`、`check`、`gate` 的提问形式、起草、大纲编辑器。
    3. **并行**：`parallel`、并行的逐项、合并。
    4. **跨节点**：步骤可以指定在别的节点上执行。另立 ADR 修订 [ADR-56](#adr-56-twin-可以使用别的节点daemon-作为受限设备配对范围由被使用的节点定)，方向先定下来：调度者只有运行所在的节点，别的节点只执行步骤、不转派；沿用 Twin 连接的设备身份，范围（项目、允许的角色、名额）仍由被使用的节点定；代码作为 git 对象经 E2E 通道在节点之间传，接收方导入到专用的引用命名空间，两边要有同一个仓库。在那之前，跨节点仍然只有 ADR-56 的「记一项并派发」，回来的只有文字结果。**范围在 [ADR-84](#adr-84-流程的角色可以用镜像-agent) 之后变小了**：用另一台机器上的 agent 担任角色已经不用等这一期，镜像角色做到了，代码留在原地；这一期要解决的只剩一步在另一台机器的工具链上执行。写那份 ADR 时先问一句还有没有人需要它：项目在哪台机器上，流程就可以在哪台机器上跑。

**修订的旧决定**：

- **路线图「明确不做：通用的多 agent 编排框架」和 ADR-1**：收窄为不做自由连线的图定义、编排用的表达式语言、由 agent 充当协调者的编排、agent 之间直接传消息。块结构的流程要做。
- **ADR-54**：daemon 上的调度者从 Twin 一个变成 Twin 和运行两个。第 4 条「接力围着清单项转、每次是新会话、会话用完即弃」不变，变的是代码在同一个 worktree 里累积、交接多了声明的输出。第 6 条的用意（agent 写的东西不自动成为指令）在流程里由 `gate` 承担，去掉它要人明确去做。「否掉」里的各条不变。
- **ADR-34 和 [spec/daemon.md § 10.1](spec/daemon.md#101-每会话-worktree)**：
  - 「同一个 worktree 只属于一个会话」改为属于一个会话或一次运行。
  - 第 8 条「提交是客户端发给 agent 的快捷消息」多一个例外：运行里每步结束时的检查点提交由 daemon 做，提交信息是固定格式，仍然不调模型。
  - 第 4 条「不执行仓库里定义的脚本」不变，但多了一个相邻的入口：机器主人在机器上定义的 `check` 命令（第 11 条）。
  - 「守住的三条线」里的「不做终端、不做远程 shell」仍然不做，但有了 `check` 之后它旁边多出一条窄的路径：已配对设备定义不了命令，却可以开始一个运行，让其中的 agent 改测试或构建脚本，再由机器上定义好的 `check` 去执行。执行的这一步不经审批，也不在 agent 自己的沙箱里（代价见下）。
- **[spec/daemon.md § 1](spec/daemon.md#1-职责边界)** 的「daemon 做的事」包括按人保存的定义执行流程。
- ADR-49、ADR-56、ADR-75 不变：`anycon mcp` 仍然不调度、不保存状态、不暴露审批，流程的方法不进它的工具；跨节点仍是 ADR-56 的范围，直到第 4 期的 ADR；远程能改的配置不增加命令类的键。

**原因**：

- **为什么放开编排**：背景里的四样都是「用户定结构」的事，放不进分拣。不做的话，用户只能在一台已配对的设备上用 SDK 自己写循环：那个脚本能答复权限请求，进程退出就停，状态不在节点上。
- **块结构而不是自由连线**：自由连线的图要靠校验去排除分叉和汇合不配对造成的死锁、回边造成的不终止，很难排干净。块结构在构造上就不会死锁；每个循环有上限，所以一定终止，最坏的花费在开始之前就能算出来。它还正好是一份缩进的清单，界面不需要画布；嵌套的结构也比「节点加边」更容易由模型起草、由 daemon 校验。
- **daemon 确定性执行，模型只做封闭的选择**：和 ADR-54「第 4 步的实现修订」同一个理由。被注入的内容最多让某一步选错一个值或写坏一份输出，改不了结构和上限；每一步都有记录，重启能恢复。
- **完成不靠 agent 自己说**：实现者说做完了，不等于做完了。把「通过」交给另一个步骤（换一个 agent 审查、跑一条命令、问判断后端）才有把关的意义。审查缺省换一家的 agent，是因为同一个模型不容易看出自己的错。
- **只由人保存、起草不落库**：会话内容、仓库文件和网页里都可能有注入的指令（ADR-54「原因」）。流程保存之后会被反复执行，未经人看过就生效，等于把一次注入变成长期的指令。
- **worktree 归运行、每步一个提交**：接力、重试、并行的合并、没有进展的判断，都要一个确定的代码状态，而 agent 不一定自己提交。提交在分支上而不是藏在别处，是因为验收要看的就是这条分支。
- **声明的输出和固定的比较，不做表达式语言**：表达式语言是又一个要设计、要限制、要向用户解释的东西；控制流只需要「等不等于」和「过没过」。
- **`check` 的命令留在机器上**：把关用的命令值得做成确定性的一步，但它是 daemon 直接执行的命令，和 agent 的命令行同属「只能在机器上」的那一类。
- **运行结束进待验收**：对外的动作留给人（ADR-54 第 5 条）。无人值守跑了几十个会话之后，更需要人在 push 之前看一眼。
- **跨节点只有一个调度者**：两个节点各自调度同一个运行，预算和责任都说不清（ADR-56「不转派」的理由）。
- **界面用大纲**：左栏和手机上都放得下。画布要拖拽、缩放、对齐，换来的只是把同一个嵌套结构画成图。

**否掉**：

- **自由连线的图（节点和边）**：见原因。需要的跳转可以改写成这五种构件的嵌套。
- **通用的表达式语言或模板语法**：见原因。
- **由用户写的外部程序决定下一步**（daemon 每次唤醒把现状交给它，它返回动作）：结构在程序里，daemon 看不见，算不出上限、显示不了进度，也没法由模型起草和校验；用户还要在机器上写代码、部署、维护。
- **把流程做成「一个 agent 当协调者」**（把开会话、发消息的工具交给它，由它决定谁做什么）：`anycon mcp` 已经给了调用方这些原语（ADR-49），用户可以让自己的 agent 这样做，那是调用方的事。anycon 自己的流程不这样做：结构和结束条件都成了模型的临场决定，不能预先算出花费，不能从记录恢复，一次注入能改变整个走向。
- **由模型在收尾时自报「继续 / 完成」来驱动循环**：见原因「完成不靠 agent 自己说」。
- **只做一个写死的「规划、实现、审查」**：只有一种形状。它现在是内置模板。
- **运行当中由模型增加步骤或改结构**：等于没有人确认过的流程在执行。要改结构就改流程，新的运行才生效。
- **在已配对设备上定义 `check` 的命令，带节点口令确认**：ADR-75 第 1 条把「能留下一个与模型无关的持久后门的」配置留在机器上，口令确认不覆盖这一类；`check` 的命令和 agent 的命令行（ADR-75 第 10 条）是同一类。
- **在仓库里的文件定义 `check` 的命令**：仓库里定义、由 daemon 直接执行，是不经审批的代码执行（ADR-34 第 4 条），而且运行里的 agent 就能改这个文件。
- **每一步的改动存成隐藏的引用，不提交到分支**：并行的合并和跨节点都要真正的提交；验收也多一步「把它们变成分支」。
- **一个长会话里轮流换模型**：各个 agent 的会话互不通用；长上下文会被压缩、会漂移（ADR-54「无状态唤醒」）。
- **把流程做进 Twin 的分拣**（让分拣的模型按流程选动作）：顺序又回到了模型手里，而且每一步多一次判断调用。
- **画布式的编辑器**：见原因。
- **流程存在 hub 上或经 hub 同步**：流程是内容（[ADR-5](#adr-5-会话历史存-daemonhub-只中继)）。节点之间要用同一个流程，先靠导出和导入。

**代价 / 限制**：

- **定位变了**：anycon 多了一个要长期维护的引擎和一种定义格式，不再只是连接层加一个只管清单的调度者。
- **每一条「上游输出进下游消息」的通道都能传递注入**：上游的 agent 被注入之后，它的输出会进下游 agent 的上下文。声明的输出、`> ` 前缀和 `gate` 让它更难，不是隔离；`map` 的条目更是直接成为任务。上限是每个角色的权限模式和 agent 自己的审查器；「不 push、不开 PR」（护栏，不是边界，而且只有声明了它的 agent 才有）和最后的验收让后果停在分支上。
- **`check` 在 agent 的权限体系之外执行代码**：命令是人定的，但它跑的测试和构建脚本可能是这次运行里的 agent 刚写的。它以 daemon 用户的权限执行，不经过 agent 的审查器，也不在 agent 自己的沙箱里（比如 Codex 会话在沙箱里写出的测试，会在沙箱外被执行）。定义一条 `check` 命令就是机器主人接受这一点。不用 `check` 的流程没有这个问题，代价是把关只剩另一个 agent 的判断。
- **`judge` 和起草会把内容交给判断后端**：上游输出的摘录、人写的描述，`api` 种类由 daemon 直接发给配置的那个模型服务，不经 hub；`agent` 种类发给那个 agent 自己的模型服务。和分拣、提炼一样（ADR-54「代价」）。上游 agent 的输出进了 `judge` 的输入，是一条新的注入路径：后端是 Codex 时，被注入的指令可能让它读这台机器上的文件、再写进回答里（§ 25.4 已有的限制）。`judge` 步骤还和 Twin 的分拣、规则的提炼共用判断后端，一个节点同时只有一次调用，会互相排队。hub 仍然只看到元数据：多出来的是这些会话的流量大小和时间；等人的通知如果用新的类别，hub 多认一个类别词。
- **daemon 会在运行的分支上提交**：分支的历史里有检查点提交，这些提交不签名、不跑 hook。agent 留在工作区里、没被忽略的文件（草稿、日志）都会进提交，而这条分支之后可能被 push。daemon 运行 git 时，仓库配置里的 clean filter 等外部命令照样会被执行（ADR-34「已知限制」）。被 `.gitignore` 忽略的文件不在提交里，重试回到输入提交时它们还在（构建缓存之类），可能影响结果。
- **花费是各层上限的乘积**：缺省模板在「最多 12 条、每条最多 3 轮」时最多派发 74 次（规划 1 次，12 × 3 × 2 次，复查 1 次）。几个角色用的是各自 agent 的订阅额度；anycon 只按次数限，不知道钱数。
- **声明的输出靠 agent 照做**：这是提示，不是保证。不照做的模型会让步骤停下来等人。
- **无人值守的程度取决于 agent**：没有自动审批模式的 agent 每个请求都等人；ACP agent 没有 `system_prompt_append`，规则注入不进去（ADR-54「代价」）；「不 push、不开 PR」现在只有 Claude Code 有，别的 agent 担任角色时，挡住它顺手 push 的只有它自己的权限机制。
- **每次执行都是新会话**：循环里实现者改下一轮时要重新读代码和上一轮的意见，比续接会话多花 token。续接留到以后，要先定它和重试、派发计数的关系。
- **没有进展的判断是启发式的**：它只认「提交没变、输出一字不差」，换了说法的原地打转要等到轮数上限。
- **块结构表达不了任意跳转**：要改写成嵌套。改写不顺手的形状仍然可以用 SDK 在客户端自己编排，那个脚本的权限是一台已配对设备的。
- **只支持能开 worktree 的项目**；流程按节点存，节点之间不同步；运行所在的节点离线，运行就停在那里。
- **每一期都改变威胁模型**（第 1 期：daemon 按流程发起一连串会话，上游 agent 的输出进下游的提示，daemon 在分支上提交；第 2 期：`check`、`judge` 和起草；第 4 期：代码跨节点），到那一期要同时改 [architecture.md § 5.6](architecture.md#56-威胁模型)、`docs/privacy.md` / `docs/privacy.zh-CN.md`、两份 README 的隐私要点和 `SECURITY.md`。

**第 2 期的实现修订**（规格见 [spec/daemon.md § 30.17–§ 30.20](spec/daemon.md#3017-choice-构件) 和 [§ 30.9](spec/daemon.md#309-gate-步骤)）。写规格时定下来的、上面各条没有写到或者要改的地方：

1. **`check` 没通过是一个结果，不是出错。** 它有两个固定的输出：`result`（枚举 `pass` / `fail`）和 `output`（命令输出的末尾）。第 5 条说的「某个 `check` 通过或没通过」就是对 `result` 的 `eq` / `ne` 比较，条件不需要新的写法。超时和被信号终止算 `fail`：测试卡死也是没通过，循环应当接着转，而不是停下来等人。只有命令启动不了、没有定义才暂停。
2. **`check` 不改分支。** 命令结束之后 daemon 把工作区恢复到它开始时的提交（改动先存成引用，做法同 `changes = discard`）。把关的一步如果能留下改动，「这一步之后代码是什么样」就取决于测试顺手写了什么文件。要留下改动（格式化、生成代码）就用 `agent` 步骤。
3. **检查命令存在 daemon 的库里，按项目名记，是一个 argv 数组，不经过 shell。**
   - 库而不是 `config.toml`：项目名可以是任意文字，做成配置键不好写；定义、列出、删除都经本机 CLI。
   - argv 而不是一行 shell：daemon 执行的东西和人写下的东西一一对应，不依赖机器上是哪个 shell；要用 shell 就把它写成程序。
   - 项目经 anycon 改名、移进回收站或解除关联时，它名下的命令一起删掉：命令是给那个目录里的代码定的，不该落到之后同名的另一个项目上。
   - 已配对设备读得到命令行（`flow.checks`）：开始运行的人要看得到它会执行什么。
4. **正在跑的 `check` 占运行的名额**（`max_sessions`）。不然十次运行可以同时各跑一遍测试，把机器拖垮；它不是会话，所以不占 `sessions.max_concurrent`，也不计派发。
5. **`judge` 的输入里有这一项的标题和正文**（第 3 条原来只说「上游输出的摘录和一个问题」）。判断「这份输出够不够」这类问题离不开目标；不带的话，流程的作者只能把目标抄进问题里，而问题是定义里的固定文字。代价是清单项的文字也交给判断后端，和 Twin 分拣已经在做的是同一类事，写进威胁模型。
6. **`gate` 的提问形式有两个输出**：`choice`（声明了选项时，一个枚举，可以进条件）和 `answer`（人写的一段话，可以进下游的消息）。`answer` 在消息里标成用户在这次运行里写的，不标成「数据、不是指令」：它确实是人的指令。问题和选项是定义里的固定文字，不能由上游步骤的输出生成：由模型写问题给人答，等于让模型借人的手改走向。
7. **`choice` 走哪个分支记成一条执行，只算一次。** 条件引用的输出在同一个位置上不会变，重算也是同样的结果；记下来是为了界面不用自己实现条件的算法就能显示走了哪一支，也为了运行记录里有这一笔。`choice` 不算一层位置：分支里的步骤和它属于同一个块，所以 `loop.until` 可以引用分支里的步骤，没走到就算不成立。
8. **起草是一次同步的 RPC，最多修一次。** 第一份定义解析不出来或者通不过校验时，把问题列给模型再要一次；还不行就把最后一份连同问题交给人在编辑器里改。不落库、不发通知，所以也没有「起草记录」这种东西要保留和清理。
9. **判断后端多一个位置 `flow`**，`judge` 步骤和起草共用，空时跟随 `triage`。有别的判断调用在进行时 `judge` 步骤等着（`hold = judge`），不算出错；没配或者今天的次数用完则暂停，由人处理。
10. **`flow.start` 在开始时就检查**流程用到的检查命令在这个项目上都有定义、有 `judge` 步骤时判断后端可用。等跑到那一步才发现，前面的派发就白做了。
11. **定义的格式版本不变**，节点用 `capabilities.flow_routing` 表示支持第 2 期。只增加了取值，旧 daemon 遇到它们本来就拒绝（第 1 条）。

否掉的：

- **`check` 用一行 shell 命令**：见第 3 条。
- **`check` 的命令随运行快照**：运行当中机器主人改了命令，应当以他最新的定义为准；快照也会让「删掉命令来堵住一条执行路径」不起作用。
- **给 `check` 加 `retries`**：没通过是结果，重来由循环表达；启动不了重来也一样启动不了。
- **`judge` 步骤里让模型自由回答、再由下一步解析**：走向只能来自声明过的值（第 9 条「模型能影响的只有封闭的几处」）。
- **起草的结果先存成「草稿」状态的流程**：没看过的定义落了库，就多一种要解释的状态，也多一条「模型写的东西未经确认就在库里」的路径。
- **Web 上定义检查命令**：第 11 条。
- **给条件加「或」**：写成两个分支就是「或」；一加就要定优先级和括号，离表达式语言只差一步。


**第 3 期的实现修订**（规格见 [spec/daemon.md § 30.21](spec/daemon.md#3021-并行)）。写规格时定下来的、上面各条没有写到或者要改的地方：

1. **车道**。`parallel` 的每个分支、并行的 `map` 的每一条叫一条车道，各有一个 worktree，从上一层此刻的提交分叉；嵌套的并行合并回外面那条车道，不直接回运行的 worktree。第 6 条的「每个并行的块从分叉点的提交另开一个 worktree」由此落到每一份同时跑的东西上：`map` 的条目也是同时跑的。
2. **前面的都合并了就合并**，不等整个块做完。`parallel` 的各分支分叉点相同，结果和第 6 条的「都结束后按书写顺序逐个合并」一样；`map` 前面的条目做完就合并，后开始的条目从合并之后的提交分叉，看得到前面的改动。并行的 `map` 同时最多有 `parallel` 条没合并，所以同时存在的 worktree 有上限，后面的条目也不会离前面太远。
3. **合并是 daemon 做的 `--no-ff` 合并提交**：固定格式的提交信息，不签名、不跑 hook，同第 6 条的检查点提交。车道没有新提交（只读的步骤）就不合并。合并之后移除车道的 worktree 和分支。
4. **冲突**：`parallel` 和并行的 `map` 可以声明一个解决冲突的 agent 步骤（`resolve`），它在停着冲突的上一层 worktree 里开会话，计一次派发。解决没解决由 daemon 检查（没有未解决的路径、没有冲突标记），不看 agent 怎么说，同「完成不靠 agent 自己说」。没声明、或者次数用完，运行暂停（`merge_conflict`），人选一种恢复：再让一个角色解决、自己在机器上解决、放弃这一支的改动（存成引用，不丢）。
5. **车道里不能有 `gate`**。一次运行同一时刻只等一个人的答复；要人看的放在并行之前或之后。
6. **暂停仍然按整个运行**：任何一条车道出错、碰到限额、被人接手，整个运行暂停，别的车道跑完手上那一轮就停。「当前执行」可以有几条，人接手、卡住、限额、镜像 agent 不可用都按执行各自判断。
7. **`max_parallel` 真正算出来**（原来恒为 1），上限 16，它同时也是同时存在的车道数的上限。节点的 `max_sessions` 缺省仍是 2，并行的流程要人调高；daemon 不替人调，第 8 条「给人留一个名额」不变。
8. **定义的格式版本不变**，节点用 `capabilities.flow_parallel` 表示支持第 3 期。`parallel` 是新的构件，旧 daemon 拒绝；`map` 多的两个字段旧 daemon 会忽略、按串行跑，所以客户端按能力位才提供它们。这和第 1 条「不认识的就拒绝，不跳过」有出入，代价只是慢：串行跑出来的结果和并行的一样，只是没有用上 `resolve`。
9. **威胁模型不变**。多出来的是 daemon 合并时仓库配置里的 merge driver 会被执行，和检查点提交时的 clean filter 是同一类（ADR-34「已知限制」）。

否掉的：

- **整个块做完之后再统一合并**（包括 `map`）：后面的条目看不到前面的改动，冲突更多；做完的车道的 worktree 要一直留着。
- **squash 成一个提交再合并**：丢掉车道里每一步的检查点提交，验收和「这一条开始以来的改动」都看不到分步的历史。
- **rebase 车道再快进**：改写了车道的提交，执行记录里的 `input_sha` / `output_sha` 就对不上了。
- **车道共用运行的 worktree**：一个 worktree 同一时刻只有一个 turn（[spec/daemon.md § 30.11](spec/daemon.md#3011-清单项会话和通知)），共用就等于串行；放开那一条，几个 agent 的改动会混在一起，提交分不清是谁的。
- **冲突时自动取一边**（`-X ours` / `-X theirs`）：悄悄丢掉一边的改动。
- **车道里允许 `gate`**：`FlowRun.gate` 要变成列表，「待处理」里同一项要有几个互相独立的问题，推送也要分别去重。等有人需要再说。
- **每条车道单独暂停、别的车道照常往下走**：暂停就成了运行的一部分停着、一部分在走，人要分别处理和恢复；一条车道出了要人看的问题，多半整次运行都该停下来看。
- **daemon 按 `max_parallel` 自动调高节点的名额**：名额是人给运行整体设的上限（第 8 条），流程的定义改不了上限。

**运行结束之后接着做的工作（2026-12-28 修订第 7 条）**：原文「清单项的 `activity` 把运行算进去……结束是 `review`」只在运行结束之后没有人再用它的会话时成立。人可以在这些会话里接着让 agent 改（第 7 条之后它们和普通会话一样），这时这一项还停在待验收、显示的结论也是旧的，会让人对着已经变了的代码验收。现在最近一次运行结束之后，它主线上的会话里做的工作算进 `activity`，正常结束的轮记 `result`（带 `run_id`），见 [spec/daemon.md § 30.11](spec/daemon.md#3011-清单项会话和通知)。运行自己的轮仍然不记：每一步的结果在执行记录里。和普通派发的会话不同的地方：

- 只看运行主线的会话，并行车道的会话不算（worktree 已经删掉）。
- 只有正常结束的轮记 `result`，出错、取消的轮不记，免得一轮什么都没做出来的把运行的结论换掉。
- 由运行结束之后开始得最晚的那一轮决定，不是最近建立的那个会话；那一轮的会话被删掉就由剩下的决定。运行结束之后没有做过事时是 `review`，会话停在什么状态、是否都被删掉都不影响（普通派发没有关联会话时是 `waiting`）。
- 没开成轮的消息只在它的会话是 `error` / `interrupted` 时让这一项 `waiting`，按发进来的时间和各轮比先后；人取消排队中的消息不改变结果。
- 正常结束而缺结果时仍是 `review`（运行的交付还在）。
- 建立得比这件后续工作晚的普通派发盖过它，这一项由派发的会话决定。

**对交付提修改开一次新的运行（2026-12-28 补充决定）**：验收的人看完一次 `done` 的运行的交付，要改的地方可以开一次**返工运行**：同一个清单项上的又一次运行，分支从人看过的那个交付提交开始，是新的分支、新的 worktree。较早那次运行、它的分支、worktree 和会话都不改，两份交付可以对照。人写的要改什么和总目标走到同样的地方（步骤消息、解决合并冲突的消息、`judge` 的输入），所有流程一个做法。返工运行只由人开：发给 agent 的那一段写明是用户看过结果之后写的，带 `origin_session`（会话里的 agent 替用户开始，ADR-89）的请求被拒绝。规格见 [spec/daemon.md § 30.6](spec/daemon.md#306-开始运行)「返工」。往结束了的运行的会话里发消息接着改（上一条）是另一个单独的动作，照旧。

后果：返工运行的分支不推送，较早那次分支上已有的 PR 不会被它更新。决定这一项 `activity` 和后续 `result` 的是最近一次没有取消的运行：开始返工之后是返工运行，较早那次的会话里再做的事不再算进来；返工运行被取消时它什么都没交付，等人看的仍是较早那次的交付，决定权回到较早那次。

否掉的：

- **重新进入结束了的运行**：它的定义快照、上限和步骤记录已经封口；结束了的运行再打开，`done` 对 `activity` 和验收的含义就变了。
- **接着在较早的分支上做**：两次运行写同一条分支，较早那次的会话还能往里写，worktree 由谁清理也说不清；已有的 PR 会在看的人眼皮底下变。
- **猜自定义流程里哪几步该收到修改要求**：节点不知道步骤各自干什么，所以它跟着总目标走，每个流程都一样。

## ADR-83 镜像的 `auto` 模式：项目节点按连接信任源节点上 agent 自己的审查器

**状态：已决定，已实现。** 规格见 [spec/daemon.md § 29.14、§ 29.15](spec/daemon.md#2914-auto-模式)，验证到哪了见 § 29.13。下面沿用 [ADR-79](#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行) 的叫法：A 是有 agent 的节点，B 是有项目的节点。

**背景**：ADR-79 第 8 条定的是放行只由 B 决定，B 给镜像 agent 的三个模式都不带 `unattended`。结果是镜像会话里每条命令都要人批（`accept_edits`），或者每次写文件和每条命令都要批（`default`），不然就得选危险的 `bypass`。人不在屏幕前，会话就停着；流程（[ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行)）也因此没法让镜像 agent 无人值守地担任角色。

本机会话的无人值守靠的是 agent 自己的审查器（[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 5 条：Claude Code 的 `auto`、Codex 的 `auto_review`）。对用户来说，改另一个节点上的项目和改本机的项目是同一件事，应该有同一种做法。

实测（[spec/daemon.md § 29.4](spec/daemon.md#294-a-上各种-agent-怎么对接)「`auto` 模式下的实测」，Claude Code 2.1.333）：`-p` 下 `auto` 模式可用；MCP 工具的调用进审查器，被拦的到不了 MCP server；整个 server 的放行规则排在审查器前面，逐个工具的放行规则可以只放过一部分工具；连续被拦三次之后 CLI 改成向权限宿主询问；内联的 `autoMode` 设置在不加载用户设置时也生效。

**决定**：

1. **B 的模式表多一个 `auto`。** 读、搜索、看改动、写文件、改文件直接执行；命令要 A 上 agent 自己的审查器放行过才直接执行，没放行过的问人。`risk = normal`，带 `unattended` 标记。
2. **它是一条按连接的信任，缺省关。** 审查器跑在 A 上，B 核实不了某次调用审没审过。所以 B 的每条镜像连接有一个开关「信任这个节点的审查器」：
   - 缺省关。关着时，这条连接上的 agent 没有 `auto` 这个模式。
   - 打开要主人确认：经 hub 调用要 B 的节点口令（[ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认)），B 的本机 CLI 上不用。关掉不用确认。
   - 打开和关掉都给 B 的已配对设备发安全事件、写审计。断开连接再重新建立，开关回到关。
3. **一种 agent 有没有能用的审查器由它在 A 上的 adapter 声明**，条件是对某个最低版本实测过三件事：要审的工具调用确实进审查器；被拦的调用到不了 B；审查器不可用时退回逐条询问，不是不审就执行。第一步只有 Claude Code（2.1.333 起）。Codex 的 `auto_review` 管不管 MCP 工具要另测；OpenCode 没有审查器，没有这个模式。
4. **哪些工具要审由 B 定，随工具表交给 A。** 现在只有执行命令的那一个。读、搜索、看改动不改任何东西；写文件和改文件已经被 B 限制在工作目录里（ADR-79 第 7 条），和本机 `auto` 模式「工作目录里的编辑不审」是同一条线。
5. **A 给每次调用标明审没审过，缺省是没有。** 只有进程确实跑在审查模式下、这次调用也没有被 agent 转成询问时才标「审过」。agent 退回询问的调用（审查器连续拦下之后、审查器不可用时）照常转给 B，标「没审过」，由 B 问人。
6. **执行不执行仍由 B 在调用到达时判断。** `auto` 模式下，要审的工具标了「审过」才直接执行；没标、开关已经被关掉、A 不再声明审查器，都问人。路径边界、`[mirror] target`、不写 `.git`、审计、取消都不变。审计里放行的来源多一种：审查器。
7. **被审查器拦下的调用不到 B**，模型拿到的是拒绝。A 把这件事作为一条提示交给 B，进会话历史，写明是哪个工具、理由是什么。
8. **切进、切出 `auto` 要重启 A 上的进程**，之后续接同一段对话。
9. **「不 push、不开 PR」由 B 的工具门挡。** 审查器的内置规则把推送到会话所在仓库当成正常操作，所以这道护栏不能指望它。镜像 agent 声明 `no_push` 选项（[spec/daemon.md § 22.5](spec/daemon.md#225-不-push不开-pr)），打开时 B 按命令模式拒绝 `git push` 和 `gh pr create / new / merge`，不问人。对三种 agent 都成立。它是护栏，不是边界。
10. **Twin 仍然不选镜像 agent。** 以前靠的是镜像 agent 没有带 `unattended` 的模式，现在改成按 `AgentInfo.host` 排除。流程的角色能不能用镜像 agent 不在这里放开，由 [ADR-84](#adr-84-流程的角色可以用镜像-agent) 定。

**修订的旧决定**：

- **ADR-79 第 8 条**「放行和审批由 B 决定，不看 A 怎么说」：`default`、`accept_edits`、`bypass` 三个模式不变。`auto` 模式下，命令的放行依据是 A 报的「审查器放行过」，前提是 B 的主人对这条连接打开了信任。
- **ADR-79 第 8 条**「模式是 B 给镜像 agent 定义的一小组，对所有种类的 agent 都一样」：`auto` 只对声明了审查器的 agent 有。
- **ADR-79「否掉」里的「用 agent 自己的审批给操作把关」**：收窄为缺省不用。那一条的理由（A 可能被入侵；约束在 A 上是护栏，不是边界）仍然成立，所以这里做成由 B 的主人逐条连接打开的信任，而不是一个谁都能选的模式。
- **ADR-79 第 4 条**：A 给一条连接的范围不变，没有单独控制审查器的项。

**原因**：

- **对提示注入，保护和本机的 `auto` 相同。** Claude Code 的审查器只看用户消息、`CLAUDE.md` 和工具调用，不看工具结果，所以项目文件里的注入内容到不了它。这一点和工具在哪台机器上执行无关。
- **差别只在 A 被入侵。** A 可以把没审过的调用标成「审过」。这是一种对 A 的信任，所以它按连接、缺省关、打开要主人确认，和建立连接本身要主人确认是同一类放宽。
- **缺省「没审过」、由 B 在调用时判断**：审查器被服务端关掉、模型不支持、CLI 退回了手动模式、A 是不认识这个字段的旧版本，结果都是退回问人。
- **`risk` 是 `normal` 而不是 `dangerous`**：标成危险模式，流程和无人值守的派发就都用不了它；而它在注入这条线上和本机 `auto` 一样。A 被入侵这条线由连接上的开关表达，不由模式的风险等级表达。
- **写和改不过审查器**：每次改文件都多一次模型调用，换不来多少东西，B 的路径边界已经管住了它能写到哪。
- **重启而不是会话中途切换**：会话中途切换模式配 MCP 工具没有测过。

**否掉**：

- **B 自己跑一个审查器**（用判断后端，或者经镜像连接向 A 要一次性调用）：B 通常没有模型可用，这正是它用镜像的原因；自己维护一套分类规则，质量和工作量都不如现成的；经 A 调用的话，A 被入侵时同样可以一律回「放行」。没有审查器的 agent 以后需要时再看。
- **在一次运行或一个会话里，人批过的整条命令之后不再问**：命中率没有数据，模型每次写的命令常带不同的参数和管道；没见过的命令仍然让会话一直等人。
- **按工具放行整次运行的命令**：等于这次运行用了 `bypass`。
- **进程总是用 `auto` 拉起，由 B 的模式决定看不看标记**：`default` 和 `accept_edits` 下审查器也会拦调用，人看不到询问，现有模式的行为就变了；每条命令还多一次模型调用。
- **审查器拦下之后直接算拒绝，不转成询问**：无人值守时模型只能绕开或者放弃，人没有机会放行一条其实没问题的命令。

**代价 / 限制**：

- **威胁模型变了**：在打开了信任的连接上，A 被入侵时，能在 B 上任何一个 `auto` 模式、有 turn 在跑的会话里不经人批准执行命令，以 B 的 daemon 用户身份，没有沙箱。B 核实不了「审过」这个标记。[architecture.md § 5.6](architecture.md#56-威胁模型)、`docs/privacy.md` / `docs/privacy.zh-CN.md`、两份 README 的隐私要点和 `SECURITY.md` 已经一起改。
- **审查器是模型的判断，不是边界**，和本机一样。实测里用户明说要跑的 `curl … | bash` 它放行了。改了测试文件再跑一条普通的测试命令，执行的就是 agent 刚写的代码，审查器不拦。
- **审查器对「项目」的理解是 A 上的**：它的内置规则说的项目范围、会话仓库，指的是进程启动时所在的目录，而被镜像的进程的工作目录是 A 上的空目录。对接层在审查器的环境说明里写明项目在另一台机器上；这段说明的效果没有单独测过。
- **多一次模型调用**：每条被审的命令在 A 上多一次往返。企业版和按用量计费的账号上，审查器的调用计入用量，花的是 A 的额度。
- **审查器不一定可用**：账号、模型或服务端的开关都可能让它不可用，那时这个模式等于每条命令都问。
- **只有 Claude Code**。镜像 agent 的模式不再对所有种类相同。
- **`no_push` 按命令模式匹配**：挡的是照常干活的 agent 顺手 push，挡不住脚本里再调 `git`、`gh api`、别的工具（同 § 22.5）。
- **没有验证的**：审查器不可用时 CLI 的行为（文档说退回手动模式）；子 agent 发起的调用怎么审；A 是 Windows 或 Linux；会话中途切换模式；Codex 的 `auto_review` 对 MCP 工具。
## ADR-84 流程的角色可以用镜像 agent

**状态：已决定，已实现。** 规格和验证到哪了见 [spec/daemon.md § 30.16](spec/daemon.md#3016-镜像-agent-担任角色)。下面沿用 [ADR-79](#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行) 的叫法：A 是有 agent 的节点，B 是有项目的节点；流程（[ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行)）在 B 上运行。

**背景**：流程和镜像是分头做的，合到一起时先把它们隔开了：流程的角色只能用本机的 agent（[spec/daemon.md § 30.6](spec/daemon.md#306-开始运行)）。理由是流程收尾要先确认 agent 进程退出再提交，而镜像 agent 的进程在别的节点上。这带来两个后果：

- 典型的镜像节点（有项目、没装 agent）上流程完全跑不了。
- ADR-82 的内置模板让审查缺省换一家 agent。节点上只有一个本机 agent 时，另一家只能来自镜像，而它不能用。

当时缺的两样现在有了：镜像会话的 `auto` 模式和由 B 的工具门挡的「不 push、不开 PR」（[ADR-83](#adr-83-镜像的-auto-模式项目节点按连接信任源节点上-agent-自己的审查器)）。

**决定**：

1. **镜像 agent 可以担任流程的角色。** 权限模式、`no_push` 的规则和本机 agent 一样：缺省取第一个带 `unattended`、不是危险模式的模式，镜像 agent 上就是 `auto`，前提是这条连接打开了对审查器的信任；没有 `auto` 时用它的缺省模式，这个角色的每次改文件和每条命令都等人。
2. **缺省不替人选镜像 agent，除非没有别的可选。** 没指定 agent 的角色先在本机的 agent 里选；本机一个可用的都没有，才在镜像 agent 里选。带 `differ_from` 的角色要的是另一家：先找一个底下不是同一种 agent 的（`codex@A` 和 `claude-code` 算不同，`claude-code@A` 和 `claude-code` 算同一种），本机的优先；找不到再退到同一种。
3. **收尾时「进程已经退出」对镜像 agent 的含义是：B 的工具门已经关上并且排空。** 镜像会话里能改 worktree 的只有 B 自己的工具门。它关上之后，A 上的进程就算还活着也写不进来。所以镜像句柄在工具门排空之后就算关完，通知 A 关进程排在后面，等不到应答也不算没确认。没被 A 确认的关停记下来，之后补发。
4. **A 不在、A 拒绝，都不算这一步做错了。** A 离线、A 上的 agent 不可用、A 按范围或额度拒绝拉起或发消息时：这次执行保持进行中，不重置 worktree，不占重试次数，不计派发；运行暂停，原因是新的一种（agent 不可用）。
   - A 离线或 agent 不可用：等它回来，回来了自己恢复。
   - A 拒绝：按限额的那套间隔自己再试（5、15、60 分钟），之后等人。
   - 一次执行里自己恢复的次数有上限，免得来回抖动的连接让它一直空转。
5. **恢复时把这一步的任务再发一遍，不是只发「接着做」。** 消息到没到 A、A 上那段对话还在不在，B 都不一定知道。再发的消息开头写明：如果已经开始了就从停下的地方接着做，否则现在开始；后面是这一步原来的整条消息。
6. **额度只提示，不拦。** 开始运行之前，客户端把这次运行最多派发的次数和 A 给这条连接今天还剩的轮数摆在一起给人看。daemon 不据此拒绝：它手里的剩余数是几分钟前读的。
7. **信任在运行当中被关掉**：`auto` 的角色下一步开不起来，运行暂停，等人重新打开信任再恢复，或者取消。不替它换模式。
8. **Twin 仍然不用镜像 agent**（ADR-83 第 10 条），周期项的无人值守派发也一样。

**修订的旧决定**：

- **[spec/daemon.md § 30.6](spec/daemon.md#306-开始运行)** 的「镜像 agent 不能担任角色」去掉，`invalid` / `mirrored` 这个拒绝也去掉。ADR-82 第 4 条「节点上任何可用的 agent 都能担任角色」本来就是这个意思。
- **ADR-83 第 10 条**里「流程的角色能不能用镜像 agent 不在这里放开」由这一条放开。
- **ADR-82 第 14 条的第 4 期（跨节点）**范围变小：「让另一台机器上的 agent 来做某一步」已经由镜像角色做到，而且不用搬代码。第 4 期剩下的是「同一次运行里的某一步要在另一台机器的工具链上执行」。到那一期的 ADR 里再定。
- **[spec/daemon.md § 29.8](spec/daemon.md#298-事件和可靠性)**：镜像句柄关停的先后改成先排空工具门、应答，再通知 A。

**原因**：

- **工具门关上就够了**：流程要的不变量是「收尾之后没有别人再改这个 worktree」。本机 agent 只能靠确认进程退出来保证，不支持续接的本机 agent 连这个都保证不了（[spec/daemon.md § 30.15](spec/daemon.md#3015-代价--限制)）。镜像 agent 这边，写入的那只手本来就是 B 自己的。
- **A 不在不算失败**：按失败处理就要把 worktree 重置回这一步开始时的提交、开一个新会话重来，而 A 多半还是不在，重试次数白白用完。限额已经是这么处理的（同一个会话接着做，不计派发）。
- **再发整条任务**：只发「接着做」的话，消息其实没送到时 agent 手里没有任务。重复给一遍任务的代价只是多一些 token。
- **缺省不选镜像 agent**：用镜像 agent 意味着这次运行的内容到另一个节点、花那边的额度。连接是人建的，但这一次用不用它，应该是人选的或者没有别的可选。
- **额度不拦**：拦在一个可能过期的数上，会把本来能跑的运行挡在门外；跑到一半被拒也只是暂停，等额度恢复能接着跑。

**否掉**：

- **A 拒绝时算这一步失败、按重试次数重来**：见原因。
- **恢复时只发「接着做」**：见原因。
- **开始之前按 A 的剩余额度拒绝**：见原因。
- **`auto` 不可用时自动换成 `accept_edits`**：角色的模式是开始时定下来的，运行当中不替人改。
- **给镜像角色单开一种运行级的放行**（人批一次，整次运行的命令都不问）：等于让流程用 `bypass`（ADR-83「否掉」）。

**代价 / 限制**：

- **威胁模型**：一次运行会自己接连开很多个镜像会话。角色是 `auto` 时，A 上的审查器放行的命令在这些会话里都不经人批准执行（ADR-83 的代价乘上步骤数）；运行的内容（目标、上游步骤的输出、读到的文件）成批到 A。[architecture.md § 5.6](architecture.md#56-威胁模型)、`docs/privacy.md` / `docs/privacy.zh-CN.md`、两份 README 的隐私要点和 `SECURITY.md` 已经一起改。
- **花的是 A 的额度**：内置模板最坏 74 次派发，每次至少一轮，都算进 A 给这条连接的每日轮数和同时运行数。额度不够时运行停在半路等。
- **没有 `auto` 的镜像角色离不开人**：Codex 和 OpenCode 被镜像时没有审查器，它们担任会改东西的角色时每一步都要人批。
- **恢复之后任务可能出现两遍**：消息其实送到了的时候，agent 会在同一段对话里再看到一遍任务。
- **A 丢了那段对话时**（它的运行记录被清掉了），恢复之后是一段新对话：靠再发的任务和 worktree 里已有的改动接上。
- **没被确认的关停**可能让 A 上留着一个空闲的进程，占着这条连接的一个名额，直到补发成功或者 A 自己回收。
- **工具门关上不等于 B 上什么都不会再写**：一条命令在 B 上起的、脱离了进程组的后代进程杀不到，它可能在收尾和提交之后还在写 worktree。本机 agent 的命令同样如此。

## ADR-85 远程检查：流程的 `check` 步骤可以在另一台节点上执行

**状态：已实现**，见 [spec/daemon.md § 30.22](spec/daemon.md#3022-远程检查)。这是 [ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 第 14 条第 4 期（跨节点）的第一部分。下面用 B 指运行流程、有项目的节点，C 指执行检查的节点；B 和 C 之间用的是已有的镜像连接（[ADR-79](#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行)），B 是 C 的一台镜像设备，和镜像里「B 用 A 的 agent」是同一个方向。

**背景**：ADR-84 之后，「让另一台机器上的 agent 来做某一步」已经由镜像角色做到，代码不用离开项目所在的节点。第 4 期剩下的需求是「某一步要用另一台机器的工具链」。最常见的是在另一种系统上把关：项目在 Mac 上，测试要在 Windows 或 Linux 上也过。这只需要在 C 上跑一条命令、拿回结果，不需要 C 改代码。让 C 上的 agent 改代码、把提交传回 B（远程 `agent` 步骤）要双向传代码、处理远程会话的接手和限额，威胁模型也大得多，先不做，之后再定。

**决定**：

1. **只做 `check`。** B 把这一步的输入提交传给 C，C 在一个临时 worktree 里执行 **C 机器上定义的**同名检查命令，只把结果（通过或没通过）和输出的末尾传回来。C 那边工作区的改动丢掉，代码不回到 B；`check` 本来就不改运行的分支（ADR-82「第 2 期的实现修订」第 2 条），所以对 B 的运行来说，远程的 `check` 和本机的只差在哪里执行。
2. **复用镜像连接，不新增设备种类。** B 的镜像设备已经是 C 的已配对设备，有白名单、范围、吊销和审计。远程检查的几个方法加进镜像设备的白名单；没有镜像连接的两台节点要先建一条（[spec/daemon.md § 29.2](spec/daemon.md#292-镜像连接)）。
3. **C 上缺省关，只能在机器上打开。** C 有一个机器级的开关 `[mirror] checks`，缺省 `false`；每条连接的范围多一项「这台设备能在哪些项目上跑哪些检查、每天几次、同时几条」，缺省空。打开开关、放宽这项范围都只经本机通道（本机 CLI），带节点口令也不能远程做；关掉、收紧随时可以远程做。理由同 ADR-82 第 11 条和 [ADR-75](#adr-75-远程放宽节点配置节点口令作为主人确认) 第 1 条：命令虽然是 C 的主人定的，它执行的代码却来自 B，而且 B 什么时候都能发起，放开它等于给 B 一个在 C 上以 daemon 用户身份执行代码的长期入口。
4. **在哪里执行，开始运行时选，不写进定义。** 流程的定义在节点之间不同步、也不该绑定某台机器（ADR-82「否掉」最后一条）。`flow.start` 可以给每个 `check` 步骤指定「在 C 上、C 的哪个项目」，存进运行，之后不变，同角色的解析；不指定就在本机。开始时按选的地方检查这个名字有没有定义、C 给的范围里有没有它。
5. **两边是不是同一个仓库，按提交认。** C 上选的项目必须已经有这次运行的 base 提交；没有就拒绝，提示在 C 上更新那份克隆。C 不替人 fetch：自动访问远端是另一种权限，也可能很慢。
6. **代码作为 git bundle 经 E2E 通道传。** 内容是从 base 到这一步输入提交的那些提交，经已有的 blob 通道分块上传到 C，C 导入到专用的引用命名空间（`refs/anycon/remote/…`），在那里检出临时 worktree，用完删掉 worktree 和引用。bundle 有大小上限；hub 只看到分块的密文和大小。
7. **异步，结果会补取。** C 收下请求就应答，命令跑完发通知；B 断线、重启之后按请求的 id 去取结果，C 留最近的结果一段时间。同一个请求重发是幂等的，不会跑两遍。
8. **C 不在、C 拒绝，不算这一步做错了。** 沿用 ADR-84 第 4 条：运行暂停，原因是「执行的节点不可用」，C 回来了自己恢复，被拒绝按 5、15、60 分钟的间隔再试，之后等人；执行保持进行中，不占重来的次数。C 上命令启动不了才是这一步的失败（同本机的 `spawn`）。
9. **结果的处理和本机的 `check` 完全一样**：退出码 0 是通过，非 0、被信号终止、超时是没通过；输出的末尾作为数据交给下游。执行记录多记一个「在哪台节点上跑的」。

**修订的旧决定**：

- **ADR-82 第 14 条的第 4 期**：拆成两部分。这一条是第一部分（远程 `check`）；第二部分（远程 `agent` 步骤，代码改了要传回来）之后另立 ADR。第 14 条定下的方向不变：调度只在 B，C 只执行、不转派；范围由 C 定；代码经 E2E 通道以 git 对象传。设备身份改用镜像连接而不是 Twin 连接：镜像连接是后来做的、方向相同，而且已经有按连接的范围、开关和 Web 上的入口。
- **ADR-56** 不变：Twin 连接仍然只做「记一项并派发」。

**原因**：

- **先做 `check`**：在别的系统上把关是第 4 期里最常被提到的需求，它只要一次单向的代码传输和一个结果；B 的分支只由 B 上的步骤改，执行记录里的提交对得上。
- **只能在机器上打开**：见第 3 条。镜像的 agent 范围可以远程设，是因为 A 上的 agent 进程碰不到 A 的文件和 shell（ADR-79）；远程检查恰好相反，执行的就是 B 送来的代码。
- **不自动 fetch**：两边差一点（C 的克隆旧了）是常见情况，但自动 fetch 让 C 在没人看着时访问远端、用 C 的凭证，和「C 只执行 B 送来的东西」不是一回事。
- **按提交认仓库**：同一个仓库在两台机器上的目录名、远端地址都可能不同，提交是唯一靠得住的身份。

**否掉**：

- **远程 `agent` 步骤**：见背景，之后再定。
- **新的设备种类或新的节点间通道**：镜像连接已经有需要的一切。
- **在定义里写节点**：定义会绑死在一台机器上，换一台、导出给别人都要改。
- **B 把命令传给 C**：等于远程定义检查命令（ADR-82「否掉」）。
- **同步等结果**：检查可以跑两个小时，一次 RPC 等不了这么久，断线也会丢结果。
- **Web 上打开远程检查、放宽它的范围**：见第 3 条。Web 上只能看、只能关。

**代价 / 限制**：

- **C 执行 B 分支上的代码**，以 C 的 daemon 用户身份，不经过任何 agent 的审批，不在沙箱里；这些代码可能是 B 上的 agent 刚写的。B 被入侵时，能在 C 给的范围里随时这样做。开关缺省关、只能在机器上打开，是 C 的主人接受这一点的方式。
- **B 的代码到 C**：base 之后的提交（agent 写的、人写的）存进 C 的仓库，用完删掉引用；git 的对象要等 C 上的垃圾回收才真的消失。C 的主人能读到它们。
- **C 的输出进 B 的下游提示**：同本机 `check` 的输出（数据，不是指令，`> ` 前缀让注入更难，不是隔离）。
- **hub 只看到元数据**：多出来的是 bundle 分块的大小和时间。
- **两边的仓库要接近**：C 上的克隆没有这次运行的 base，就跑不了。
- **被忽略的文件不在临时 worktree 里**：每次远程检查都是一份新检出，构建缓存不共享，第一次构建从头来。
- 威胁模型变了：实现时同时改 [architecture.md § 5.6](architecture.md#56-威胁模型)、`docs/privacy.md` / `docs/privacy.zh-CN.md`、两份 README 的隐私要点和 `SECURITY.md`。

**实现前的规格修订**（[spec/daemon.md § 30.22](spec/daemon.md#3022-远程检查) 已同步；决定本身不变）：

- 执行记录上 C 的节点 id 叫 `FlowExec.remote_node`：`FlowExec.node` 和 `flow_execs.node` 已经是步骤 id，审计 `flow.check` 的 `node` 也是。
- B 打包用的临时引用按 `check_id` 分开（`refs/anycon/check/<check_id>`）：并行的车道和同一个项目上的几个运行可能同时在打包。
- B 发给同一个 C 的远程检查不超过 C 给的 `max_checks`，多出来的在 B 上等，不去撞 `no_capacity`：被拒绝会让整个运行暂停 5 分钟。
- C 上的 bundle 不进 `blobs` 表，放单独的目录、只在内存里登记，所以会话消息和 `blob.get` 都碰不到；C 重启过、bundle 被回收了回 `bundle_missing`，B 重新上传一次，不当成坏 bundle 去等人。
- C 在应答 `check_start` 之前导入 bundle（这样才能回 `bad_bundle`），所以 `check_start` 和这台设备别的请求并行处理。
- 每日次数另用一张按天计数的表：`mirror_checks` 每台设备只留 200 行，数不到 1000 次。
- 关掉 `[mirror] source`、吊销设备时，正在跑的远程检查同关掉 `checks` 一样杀掉；吊销还删掉这台设备的记录。
- B 重启之后，正在跑的远程执行先向 C 取结果，取不到再用同一个 `check_id` 重发，不按 `interrupted` 重做。
- 实现时补上的：C 已经把一个 `check_id` 记成 `cancelled` 时，B 换下一代 id 再发（C 按 id 去重，同一个只会拿回那条取消的记录）；上传当中 C 回 `not_found` 同 `bundle_missing`；连接层的拒绝按 `refused` 定时再试，认不出的拒绝原因停下来等人。
- C 上的临时 worktree 放在 `.anycon/remote-checks/<check_id>`，不和会话的 worktree 共用 `.anycon/worktrees/`：同一个目录下，B 给的 id 前缀可能撞上一个会话 worktree 的目录名，而清理会删掉它。镜像设备被暂停时不接新的检查；项目离开一个名字之前先停掉它上面的远程检查；有远程检查在跑时不装更新。

## ADR-86 外接盘掉线：根可以中途不可用，daemon 不被它拖住

**状态：已实现**，见 [spec/daemon.md § 10.2](spec/daemon.md#102-盘掉线和无响应)。修订 [ADR-45](#adr-45-多个-workspace-根) 的「暂时用不了的根要重启才生效」「主根启动时创建」和「scratch 只在主根」。

**背景**：workspace 根，尤其是主根，可以放在外接盘上。盘出问题有两种情况：一种是干净地消失，卸载之后路径直接报不存在；另一种是链路断了，设备却还没被系统拆掉，文件调用会在内核里等很久，可能几分钟，也可能一直等到重新插上。之前的实现假定根所在的盘一直在，有四个后果：

1. 主根在启动时 `create_dir_all`，失败 daemon 就退出。盘没挂上时 `/Volumes` 下建不了目录，daemon 起不来，内置盘上的关联项目和远程访问也跟着不可用。
2. 扫描根、取项目的元数据、检查 `.git`、会话每 2 秒的目录复核，都在 tokio 的工作线程上直接做同步文件调用；拉起 git 子进程的那一步也是同步的，外面的超时管不到它。盘卡住时，每个这样的调用占死一个工作线程，几次列表刷新就能把工作线程占满，整个 daemon 停住：hub 连接断开，所有会话都不动了，包括不在这块盘上的。会话的周期复核还拿着会话锁。
3. 根的集合和目录监听在启动时定下来，盘回来之后要重启 daemon。
4. 临时会话（scratch）只建在主根的 `.scratch/` 下。主根不可用时一个会话都开不了，也没法让 agent 来帮忙排查。

**决定**：

1. **根的可用性是运行时状态。** 每个根（主根和额外根）在三种状态之间变化：`available`；`missing`，即目录不在、不是目录，或者主根建不出来；`not_responding`，即经盘闸的文件操作超时、还没返回。启动时主根建不出来或超时，不再是致命错误，daemon 降级启动。不可用的根会被定时探测，回来之后自动重扫、重建目录监听、通知客户端，不用重启。配置错误（根之间重叠等）仍然拒绝启动。启动时不在、之后才出现的根，出现时按启动时的规则再判一次；判出问题就保持不可用，并记一条 error 日志。
2. **项目目录上的短文件操作经「盘闸」执行。** 盘闸把操作放到阻塞线程里跑，最多等 10 秒。超时的位置（某个根，或某个关联目录）记为无响应；之后落在它下面的操作立刻失败，返回 `busy`，`data.reason = "disk_not_responding"`，不再起新线程去卡。这个位置上卡住的调用全部返回之后（内核放弃了，或者盘回来了）才算恢复。拉起子进程也放到阻塞线程里，带超时。
3. **按名字找目录的同步函数先看状态。** `project_path` 这类同步函数只在可用的根里找。名字在一个不可用的根里时（以那个根最近一次成功扫描为准），返回说明原因的错误，不说「项目不存在」。
4. **周期复核不碰无响应的位置。** 会话每 2 秒的复核跳过落在不可用位置上的会话。复核本身也经盘闸，拿着会话锁最多等一个超时。
5. **临时会话有备用目录。** 新建临时会话时如果主根不可用，目录建在数据目录旁边的 `<数据目录>-scratch/<会话 id>`（缺省是 `~/.anycon-scratch/`）；盘正常时照旧建在主根。已有会话不搬家。daemon 按会话 id 先找备用目录，没有再用主根下的路径，所以不用改数据库，客户端照旧用 `.scratch/<id>/…` 访问。备用目录里的会话转项目返回 `invalid`，`data.reason = "scratch_on_fallback"`。

**修订的旧决定**：

- **ADR-45**：「暂时用不了，跳过并 warn」的根不再要重启才生效，盘挂上之后自动接上，启动之后才不可用的根也一样；主根建不出来时跳过，不再拒绝启动；「scratch 只在主根」改为「主根可用时在主根」。根的**集合**仍然在启动时定下来，不热加载。

**原因**：

- 外接盘掉线是常态，不该让整个 daemon 起不来或停住：内置盘上的关联项目、别的根、远程访问和 agent 都还能用。
- 一次卡住的调用只能等内核放弃，daemon 能做的是不让它占住共享的资源（工作线程、会话锁、清扫循环），并且发现之后不再往那块盘上派新的调用。
- 以「卡住的调用都返回了」作为恢复条件，不会在盘还卡着时反复把状态翻回可用、每翻一次又卡住一批线程；卡住的线程数也就有了上限，最多是发现那一刻在途的调用数。
- 临时会话本来就是「无项目会话」。它的问题只在目录放在哪里，不需要新的会话类型。

**否掉**：

- **临时会话全部放到系统盘**：把 workspace 放到外接盘的用户，多半是为了省系统盘的空间，而 agent 在临时会话里常会 clone 仓库、装依赖；转项目每次都要跨盘复制；已有的 `.scratch/` 还要迁移。
- **备用目录放在数据目录里面**：agent 不能在数据目录里工作（ADR-34、ADR-44），那里有密钥和数据库。
- **新增 cwd 是 HOME 的「无项目会话」**：临时会话已经是无项目会话；而且 cwd 是 HOME 时，附件会落到 `~/.anycon/attachments/`，撞上数据目录。
- **把所有同步文件调用改成异步**：调用点有几百处，很多在会话锁里的同步函数里。这一期先隔离高频和自动触发的路径，同步的查找函数靠状态快速失败。
- **定时对可用的根做心跳探测**：`stat` 多半从缓存返回，探不出卡住；真正的检测靠盘闸上的超时。
- **超时之后马上探测、通过就恢复**：理由同上，缓存里的 `stat` 很快就会成功。
- **Web 上把不可用根里的项目显示成「盘未连接」**：要改协议和 Web，这一期不做。这些项目暂时从列表里消失，和以前额外根不在时一样。

**代价 / 限制**：

- 盘刚卡住、盘闸还没发现的那几秒里，同步的查找函数（比如会话发消息时解析目录）仍可能占住一个工作线程，直到内核返回。
- 卡住的阻塞线程要等内核放弃才回来，期间占着 tokio 的阻塞线程池（上限 512 个）。
- 在那块盘上运行的 agent 进程会出错退出，或者卡在内核里，kill 也要等内核返回。daemon 不等它们。
- 慢盘（机械盘从休眠里转起来）单次操作超过 10 秒，会被当成无响应。几秒后恢复，期间这个根的项目会从列表里消失再回来。
- 启动时不可用的根，用「已存在的最深一级祖先的 canonical 路径 + 剩下的部分」作为固定路径。盘回来之后的 canonical 路径和它不一样时（比如根本身就是一个之后才出现的符号链接，或者大小写不同），不会自动接上，要重启 daemon。
- 拒绝表（`~/.ssh` 这类）里有项没有响应时，新的关联和浏览一律返回 `busy`。已有的关联里，和这一项有包含关系的（按它的词法路径或上一次算出的 canonical 路径）暂时按无响应处理，其余照常用。这一项在没有响应期间被改指到别处，要等它恢复响应之后的下一次复核才发现。
- 主根不可用时删除的临时会话，主根那边的目录留着，之后不会自动清掉。
- Web 能把 `<主根>/.scratch/<id>/…` 这样的本机绝对路径变成可点开的文件链接，但不认识备用目录里的路径。所以 agent 消息里提到的备用目录路径点不开。
- 拉起 agent 进程的那一步在 adapter 里，仍是同步的。开 turn 之前先查位置的状态，所以只在盘刚卡住的那几秒里有风险。
- `workspace.browse` 列的目录可能是 `~` 或 `/Volumes`，它卡住时只让这次请求失败，不改任何位置的状态，免得一个卡住的子目录连累整个 HOME。代价是反复浏览同一个卡住的目录，每次都会多卡住一个线程。`fs.read` 读文件内容、doctor 在 daemon 里做的根配置检查同理：它们只有等待上限，不改位置的状态。回收站列表统计大小时最多同时卡住 8 个线程。

## ADR-87 自动关闭的周期项归档它派出的会话，归档不算会话活动

**状态：已实现**，见 [spec/daemon.md § 26.9](spec/daemon.md#269-周期项和-pr-事件4b) 的「自动关闭」、§ 7.8 和 § 11。部分修订 [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 第 10 条 2026-11-25 的 `auto_close`，和 [ADR-53](#adr-53-会话标注待处理是布尔标记未读是已读水位都和归档分开) 第 3 条里「`archived` 会动 `updated_at_ms`」。

**背景**：每 30 分钟复制一次、开着 `auto_close` 的周期项，每份都派出一个会话；Twin 判断做完后 daemon 关闭这一项，会话却留在左栏里，带着 worktree 和未读点。一个项目下积了 213 个。`sessions.history_retention = "14d"` 也没有清掉它们：保留期按 `updated_ms` 算，而归档和「worktree 不见了」（外接盘掉线）都会把 `updated_ms` 改成当前时间，计时又从头开始。

**决定**：

1. `auto_close` 关闭一项之后，daemon 在后台把它派出的本机会话逐个归档（`worktree = auto`），只做一次。有新 turn、排队消息、待审批、后台任务的会话跳过。只有这一条路径：人关闭、`hand_back`、`wait`、模板被删或关掉 `auto_close`、别的节点的会话、流程运行的会话都不归档。
2. `updated_ms` 只表示最后一次真实活动：归档不动它，worktree 被删、保留、目录不见了的事件也不动它（仍推进 `last_seq`）。取消归档动它，免得很久以前的会话被人拿回来之后，下一次每小时清理在人用上之前就把它删掉。
3. 不加配置项，不改协议字段；协议里只改 `auto_close` 的注释。

**原因**：

- `auto_close` 本来就表示「这一份不需要人验收」，会话的结果已经记在清单项的「经过」里，留着一个没人会再打开的会话没有用处。
- 归档可逆：会话记录留着；worktree 有未提交的改动（含未跟踪的文件）就保留，没有才删，分支上有自己的提交时分支也留着；取消归档时重建 worktree。
- 保留期要按「最后一次有人或 agent 做事」算才有意义。不改这一条，归档之后的会话还要再等一个保留期才删，外接盘一掉线所有会话的计时就全部重来。

**否掉**：

- **单独的开关管归档**：`auto_close` 已经说了「不用人验收」；多一个开关，没人会去开它，积压照旧。
- **删除会话，不归档**：丢了对话记录，而这条记录是巡查结果之外唯一的细节；归档之后保留期照常会删。
- **给周期项单独设更短的保留期**：多一个配置，而且只管删除，左栏里的积压在保留期到之前还在。
- **周期性补做归档（对账）**：会把用户取消归档的会话又归档一遍。
- **新增「最后活动」列，加迁移回填**：升级的那一刻，一批 `updated_ms` 已经被推后的会话会按真实活动时间一起到期、被一次性删掉。现在的做法不回填，旧行最多多留一个保留期。

**代价 / 限制**：

- 已归档列表按最后活动排序，不是按归档时间。
- 升级前已经关闭的项，它们的会话不会被追溯归档。
- 只做一次：归档那一刻会话有新 turn、排队的消息、待审批或后台任务，或者关闭和归档之间 daemon 停了，会话就留在列表里，要人手动归档。
- worktree 里被 gitignore 忽略的文件（构建产物、复制进去的 `.env` 之类）不算未提交的改动，随 worktree 一起删掉。
- 升级前已经被推后的 `updated_ms` 不修正，这些会话最多晚一个保留期被清理。

## ADR-88 手机抽屉里少留固定的行，收起的项目记住

**状态：已实现**，见 [spec/web.md § 3.3](spec/web.md#33-手机-768px)。部分修订 [ADR-58](#adr-58-手机上的主导航回到左侧抽屉) 第 1 条和 [ADR-61](#adr-61-twin-和规则合成一个入口放在左栏底部待处理和清单放到节点过滤下面) 第 1 条（只改手机）。

**背景**：手机抽屉照搬桌面左栏的排法，会话树上面固定着 Logo、节点过滤、待处理、清单四行，下面固定着 Twin 和账号两行。iPhone Safari 带着地址栏时网页可见高度约 714px，固定的行占掉 340px，会话树只剩 374px（52%），一屏八行左右，项目多了要滑很久。抽屉关上就卸载，收起的项目再打开又全部展开，用户没法靠收起不常用的项目让列表变短。

**决定**：

1. 手机抽屉里固定的只有两行，中间全部一起滚：
   - 第一行是节点过滤（空间切换）、新建项目、搜索，关闭按钮排在最后。没有 Logo 那一行。
   - 「待处理」「清单」和会话树在同一个滚动区里，顺序不变。
   - 最后一行左边是 Twin 入口，右边是账号头像；名字和设备写在账号菜单的顶上。没有 Twin 入口时，这一行是和桌面一样的完整账号行。
2. 桌面左栏（常驻的和浮出的）排法不变。
3. 收起了哪些项目记在这个浏览器里（偏好 `sidebarCollapsed`，按节点和项目名），桌面和手机共用；默认都展开。「再显示 N 个」和「来自清单」的展开不记。
4. 抽屉的滚动位置不记，每次打开从顶上开始。

**原因**：

- 同样 714px 高时滚动区是 590px（83%），一屏十三行左右；行高（44px）和点击目标都不变。
- 抽屉每次从顶上开始，「待处理」「清单」和它们的个数一打开总看得见，往下滑找会话时才让出位置，所以不必固定。这也是不记滚动位置的理由。
- Logo 在抽屉里只是去「待处理」的另一个入口，下面就有「待处理」这一行。账号菜单不常用，留一个头像就够。

**否掉**：

- **压缩行高**：44px 是触屏点击目标的下限（`web/DESIGN.md`）。
- **往下滑时自动藏起顶栏和底栏、往上滑再出来**：列表会跟着跳，手指停在边界附近时来回闪，也容易点错。
- **整个抽屉一起滚，账号也在里面**：会话多的时候账号和 Twin 要滑到最底下才够得着。
- **「待处理」「清单」并成一行、仍然固定**：只省一半高度，两个个数和「记一项」的「＋」挤在一行里点不准。

**代价 / 限制**：

- 往下滑之后看不到「待处理」的个数，要滑回顶上；会话页和其他页面上的待审批横幅不受影响。
- 收起的项目只在项目行上显示待审批的个数，里面会话的未读点看不见；在跑的会话仍然列在「运行中」里。
- 项目改名之后算新的项目，回到展开；改名或删掉的项目留下的记录不清理，只是几个字符串。

## ADR-89 会话里的 agent 可以替用户派发清单项、开始流程运行

**状态：已实现**（daemon 和 CLI），见 [spec/daemon.md § 22.9](spec/daemon.md#229-会话里的-agent-替用户派发开始运行)。部分修订 [ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)（派发的护栏）和 [ADR-82](#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行) 第 9 条（开始运行只由人做）。Web 的「经过」现在只显示那个人，还不显示是经哪个会话做的。

**背景**：会话、清单、流程各有各的入口：清单项在清单页派发，流程在派发对话框里选。人在一个会话里和 agent 说到一半，想让清单里的某一项现在就做，或者对它跑一个流程，得离开会话去别的页面点。会话里的 agent 能运行 `anycon` 命令，但 `anycon todo run` 和 `anycon flow run` 在 anycon 拉起的 agent 里一律拒绝（ADR-54、ADR-82 第 9 条）。

这条拒绝和别处不一致。同一个 agent 可以运行 `anycon new` 开任意会话（[ADR-73](#adr-73-子会话记下创建它的会话左栏挂一层)）：不挂在清单项上，没有「不 push、不开 PR」的缺省，没有每项 20 次的上限。松的那条路开着，有上限、有记录的那条路关着，结果是想让 agent 代劳的用户只能让它走松的那条。

**决定**：

1. anycon 拉起的 agent 里，`anycon todo run` 和 `anycon flow run` 可以执行，算作替在这个会话里发消息的人做的。别的写命令不变，仍然拒绝：关闭、重新打开、删除清单项，改周期规则和处理人，保存和删除流程，暂停、恢复、取消运行，答复 `gate`，改流程设置。
2. CLI 在请求里带上这个会话（`origin_session`，取自 `ANYCON_SESSION_ID`）。daemon 只在那个会话当前这一轮是人发消息开的、还在进行时接受；流程运行的会话、Twin 派出的会话、清单项派发出来的会话的第一轮、agent 自己开的一轮、子会话里本机通道发来的消息开的一轮，都不算。
3. 接受之后，「经过」和运行记录里的发起者是开那一轮的人，另带会话 id；审计照实记调用方，`detail` 里写明替谁、经哪个会话。派发出来的会话是发起会话的子会话。
4. 有两处比人自己做更紧：不能用危险模式（不看 `permissions.allow_dangerous_modes`）；agent 记的、还没收下的项不会因此被收下。
5. 不另加一步确认。闸是发起的那个会话自己的权限模式：这条命令和 agent 运行的别的 shell 命令一样过审批或审查器。
6. `anycon mcp` 不变：没有派发和流程的工具，自报 `mcp` 的连接仍然 `forbidden`（[ADR-49](#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)）。
7. agent 怎么知道有这两条命令，不在这条决定里。anycon 不往会话里加说明（[ADR-90](#adr-90-anycon-不往会话里悄悄加提示词)）：用户可以在消息里直接说命令，或者自己给 agent 装一份说明。

**原因**：

- **用户在会话里说了，就是要它发生。** 结果应该和自己点一样：同一个 `todo.dispatch` / `flow.start`，同样的第一条消息、worktree、上限和「经过」。
- **检查「这一轮是人开的」，是 daemon 自己就能确定的那部分。** 用户有没有在消息里要求这件事，daemon 判断不了，也不该读消息的文字去判断。它能确定的是：有没有人此刻在这个会话里。没有人的会话（流程运行、Twin 派出的、一轮结束之后 agent 自己接着跑的）被挡住，这正是「agent 自己决定开更多的活」和「人让它开」的区别里能核实的一半。
- **发起者记成人，另带会话。** 只记成 agent，看「经过」的人不知道这件事算谁的；只记成人，又看不出这不是他亲手点的。两样都记，审计里调用方照实是本机连接。
- **子会话不能再派发**，所以一次请求不会一层层派下去：被派出的会话的第一轮是 daemon 的派发消息开的，之后往里面发消息的本机进程多半是它的父会话。
- **危险模式和收下留给人。** 这两件事的后果最重：一个跳过审批的会话，和把 agent 自己记的项认作人认可的。人在界面上自己做时看得见自己选了什么；让 agent 代劳时，这两样不该顺带发生。

**否掉**：

- **agent 提议，人在界面上确认之后才执行。** 更稳，但把「说一句」变成「说一句再去点一下」，而会话自己的审批已经是一道确认：在要审批的模式下，用户会看到这条命令并批准它。
- **daemon 读用户消息，判断用户是不是要求了这件事。** 要读会话内容、要调模型，得到的仍然是模型的判断，不是边界。
- **给 `anycon mcp` 加派发和流程的工具。** ADR-49 的界线不动：MCP 入口不做编排。会话里的 agent 用 CLI 就够，不需要用户另配 MCP。
- **发一个只有这个会话的进程拿得到的令牌，核对调用方真的是它。** 本机 socket 上任何进程都有 CLI 的权限，不带 `origin_session` 的调用令牌拦不住；多一套机制，边界没有变。
- **维持一律拒绝。** 见背景：它挡住的是有上限的那条路，`anycon new` 那条更松的路一直开着。
- **照常接受，但把发起者记成 agent、不做检查。** 流程运行和 Twin 派出的会话里的 agent 就能自己再开运行，没有人在场。

**代价 / 限制**（细节见 [spec/daemon.md § 22.9](spec/daemon.md#229-会话里的-agent-替用户派发开始运行)）：

- 这是护栏，不是边界：`origin_session` 是自报的，有 shell 的 agent 不带它直接发请求，照样能派发，而且记成人做的。这一点和放行之前相同。
- daemon 只知道有人开了这一轮，不知道人说了什么。注入的内容可以让 agent 在人开的一轮里运行这条命令；拦它的是会话的审批。在跳过审批的会话里没有这道闸。
- 本机通道上的消息不都是人发的（脚本、别的会话里的 agent 运行的 `anycon send`），在顶层会话里这层检查分不出来。
- 一个进程服务所有会话的 ACP agent 没有 `ANYCON_SESSION_ID`，用不了。
- agent 不会自己知道这两条命令（第 7 条）。

## ADR-90 anycon 不往会话里悄悄加提示词

**状态：规则已定**，现状逐项登记在 [spec/daemon.md § 31](spec/daemon.md#31-anycon-写给-agent-的文字)。不在用户消息和会话设置里的那几类文字，交给 agent 之后由会话事件 `agent_input` 记进会话历史（§ 31.4）；还做不到的列在那一小节的末尾。

**背景**：agent 收到的不只是用户打的字。派发清单项时第一条消息是 daemon 组装的；生效的规则写进系统提示；流程的每一步由 daemon 发消息；镜像会话带一段固定的说明。这些各有出处，但没有一条总的规矩说什么能加、什么不能加。要让会话里的 agent 知道可以用 `anycon todo run`（[ADR-89](#adr-89-会话里的-agent-可以替用户派发清单项开始流程运行)）时，最省事的做法是往每个会话的系统提示里加一段说明：用户看不到，也没有同意过。这样的东西加过一次，就没有理由不加第二次，而用户读到的会话记录和 agent 实际收到的内容会越差越远。

**决定**：

1. **范围。** anycon（daemon、adapter、CLI、Web）自己写的、会进入 agent 模型输入的文字：系统提示的追加，anycon 组装或代发的消息，交给 agent 加载的说明文件，anycon 提供给 agent 的工具说明和答复。
2. **两条要求，都要满足。**
   - **看得见**：用户能在产品里读到一字不差的原文，在会话历史里、在发起之前的预览里，或者在会话信息里。只写在源码或文档里不算。
   - **有来由**：它在那里，是因为用户自己写了它、逐条确认过它，或者发起了一个写明会带上它的动作、打开了一个写明会带上它的选项。
3. **手动开的会话缺省不带 anycon 写的任何指令。** 用户打了什么字，agent 收到的就是什么。
4. **要让 agent 多知道些什么，只有三种做法：**
   - 用户自己打开的选项或点的按钮：缺省关，打开之前显示原文。
   - 用户自己安装的 skill 或说明文件：anycon 提供文件和安装的命令，安装之前显示内容和要写到哪里，装在哪些 agent 上由用户定。
   - 用户在消息里自己写。

   版本升级不改已有选项的缺省，不替用户安装，也不更新用户已经装好的文件。
5. **不在范围里**：agent 自己的系统提示，项目说明文件（`CLAUDE.md`、`AGENTS.md`），用户或 agent 自己装的 skill、插件和 MCP server。那是用户和 agent 之间的事，anycon 不读、不改、不拦。
6. **转述也算。** 有三类文字只是把用户做过的事告诉 agent，不告诉它该做什么：附件落在哪里；几条排队的消息合成一条时的时间和分隔；对 agent 自己发起的请求的答复（拒绝、取消、超时）。它们同样要看得见：界面上显示 agent 实际收到的那一份。原文固定，里面不得夹带指令。
7. **登记。** 每一处都登记在 [spec/daemon.md § 31](spec/daemon.md#31-anycon-写给-agent-的文字)：文字是什么、什么条件下加、用户在哪里看得到原文。加一处新的或者改原文，同时改那一节。没登记的算缺陷。

**原因**：

- **会话记录要等于 agent 收到的东西。** 用户靠读记录判断 agent 为什么这么做。记录里没有的指令影响了它的行为，用户没法发现，也没法纠正。
- **两条要求各防一种情况。** 只要「有来由」，会出现用户同意了一件事、带上的却是没看过的一大段话；只要「看得见」，会出现文字就摆在会话信息里、但没有人问过用户要不要。
- **缺省不加，由用户自己装。** 一段「怎么用 anycon 命令」的说明对不用它的会话是多余的上下文，对用它的用户也该是自己选的。做成 skill 时，文件在用户的磁盘上，随时能读、能删，装到哪个 agent 上由用户定，这比 anycon 在每个会话里临时塞一段更容易核对。
- **agent 自己的东西不管**：anycon 是把用户的话送到 agent 的通道。用户给 agent 装了什么，不该经过它的审查。
- **登记在一处**：这类文字分散在 daemon、各个 adapter 和 Web 里，不集中写下来，下一次加的人不知道已经有哪些，review 的人也没有东西可对照。

**否掉**：

- **缺省给每个会话加一小段 anycon 的用法说明。** 最省事，agent 立刻就会用；但它正是这条决定要挡的东西。
- **只在会话信息里显示，不问用户。** 满足「看得见」，不满足「有来由」。
- **第一次开会话时问一次，之后一直加。** 一次同意管不了之后的文字改动；选项要能随时看到原文、随时关掉。
- **连转述也禁止**（附件的路径说明、合并的时间戳）。不说附件落在哪，agent 找不到文件。
- **转述只写在规格里，界面上不显示。** 它们不带指令，但用户读到的记录和 agent 收到的仍然不一样；哪些话算「不带指令」也要有人能对着原文核对。

**代价 / 限制**：

- agent 缺省不知道 anycon 的命令。用户不装 skill、不在消息里写明，说「把清单里那一项跑起来」时 agent 多半不知道该怎么做。
- 会话历史里记的那一份有上限和盲区（[spec/daemon.md § 31.4](spec/daemon.md#314-agent_input记进历史的那一份)）：超过 64 KiB 的文字只记开头；这个事件加进来之前的版本不记；镜像会话里一部分是 agent 所在的节点报告的，项目所在的节点核实不了；流程的步骤消息和 Web 的快捷操作只在发出之后看得到，没有发出之前的预览。
- 记录多了一类事件：带附件的消息、合并的消息、拒绝过的请求下面各多一行，镜像会话的开头多两三条。它们缺省收起，只有一行说明。
- 「看得见」不等于用户真的看了。规则的全文、派发的第一条消息都摆在对话框里，不看就确认，这条规矩就只剩形式。
- 这是 anycon 给自己立的规矩，靠 review 和登记守住，没有机制强制：一个 adapter 改了给 agent 的启动参数，只有对照登记才看得出来。


## ADR-91 账号用量在节点上只有一份，有人看才去读

**状态：已实现**，见 [spec/daemon.md § 5.8](spec/daemon.md#58-账号用量) 和 [spec/web.md § 6.3](spec/web.md#63-同步算法)。

**背景**：一台机器上装着几个 agent，各自的套餐有 5 小时和一周的额度。开会话之前要知道哪个还有余量，才好决定用哪个。原来用量只在会话的 `turn_done` 里，显示在那个会话的详情里：没开过会话就不知道，别的会话用掉的也看不到，要比较就得把几个会话一个个点开。

**决定**：

1. 用量属于账号，不属于会话：每个节点上按 agent 存一份，在 daemon 的内存里。Web 这边对应的是 `nodes` store 里的一份。
2. 同步只写这一份，显示的地方只读它。写它的有三处来源：daemon 主动读、会话 turn 结束时报的、推给客户端的通知。
3. 显示在四处：节点首页、节点设置的 Agent 标签、选 agent 和模型的弹层、会话详情。弹层是真正做选择的地方，每个 logo 下面一条短线，不用一个个点开就能比。
4. 频率分两层。Web 在页面看得见时每分钟问 daemon 一次，daemon 马上回手里有的；daemon 手里的超过 5 分钟才起 agent 进程去读。daemon 没有自己的定时器：没人看就不读。
5. 读不到就留着旧的，间隔从 10 分钟加到 60 分钟。恢复时间已经过了的窗口不显示。

**原因**：

- **5 分钟**：一次读要起一个 agent 进程（约 4 秒），还要问一次服务商，不能太密；而最短的窗口是 5 小时，5 分钟是它的六十分之一，用来选 agent 足够准。用得快的时候正是有会话在跑的时候，turn 结束时会顺带报最新的数，不用等。
- **由客户端来问触发**：一台没人看的机器不该整天每 5 分钟起一次 `claude` 和 `codex`。
- **单独的方法，不放进 `AgentInfo`**：用量每个 turn 都变，放进去会让 `agent.list` 的 `etag` 跟着变，每次重传整份模型清单，本地缓存里还会留下过期的数。
- **让 agent 的 CLI 去问，daemon 不碰凭证**：凭证的格式、存放位置和刷新都是各家自己的事，读出来用既不稳，也扩大了 daemon 能接触的东西。

**否掉**：

- **daemon 定时读，不管有没有人看。** 打开页面时数字总是新的，代价是一直在后台起进程。现在的做法打开页面后约 4 秒就到，期间显示上一次的。
- **每个显示的地方自己去取。** 四处各取各的，会同时起几个进程，数字还可能不一致。
- **单独做一个用量页面。** 要选 agent 时还得离开正在填的表单去看。
- **只靠 `turn_done`。** 不用起进程，但很久没用的 agent 正好是没有数的那个，而它往往最空。
- **daemon 读凭证直接调服务商的接口。** 见上。

**代价 / 限制**：

- 只有 Claude Code 和 Codex 有；ACP agent 没有统一的查询办法，不显示。
- `get_usage` 和 `account/rateLimits/read` 不是给第三方用的稳定接口，CLI 更新后可能变。变了就读不到，退回 `turn_done` 报的，不影响会话。
- 在 anycon 之外（终端里、别的机器上）用掉的，最多晚 5 分钟看到。

## ADR-92 平台插件与 Webhook

**已采纳。** [收发场景](spec/integrations.md)、[插件接口](spec/integration-plugins.md)和[接入指南](integrations.md)说明首版范围。ADR-54 的 PR 轮询决定继续生效。

**[ADR-94](#adr-94-官方插件放到独立仓库) 部分修订**：官方插件搬出这个仓库，插件可以是一个由 Node 运行的 JS 文件。以后还可以按名字安装（未实现）。

**背景**

[ADR-54](#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限) 评估过用 webhook 唤醒 Twin。已有的 PR 轮询能满足当时的要求。现在还希望把仓库的构建失败发到开发群，从聊天中收下任务，在原消息下回复处理结果。各平台支持的收发方式不同，还会不断增加。

**决定**

1. 节点上的 daemon 托管用户显式安装的平台插件。GitHub、飞书应用、飞书群自定义机器人和 Telegram 共用同一份接口。插件按连接运行、按包安装。客户端根据声明显示能力，沿用 [ADR-24](#adr-24-客户端不内置任何-agent-知识) 的思路。
2. 插件负责平台认证、验签、收发、回复定位和平台限流。daemon 决定允许的来源、目标、动作和披露范围，保存待处理消息、投递记录与审计。外部消息要经过人在 Anycon 的确认，才进入清单或会话。审批仍由已授权的 Anycon 客户端处理。
3. 仅发送、轮询和长连接都可只用出站网络。HTTP 回调可用自管 HTTPS 反代，也可[在 hub 登记稳定的公网入口](spec/integrations.md#31-在-hub-登记公网入口)。现有 PR 自动归档和 Twin 分拣继续使用原来的状态来源。
4. 同一部署可提供两种模式，机器主人**逐连接选择**。推荐「在线透传」，按子域名把 TLS 流量通过反向隧道送到 daemon，离线不收件。「托管接收与离线暂存」由独立服务终止 HTTPS，验证并加密落盘后向平台确认，节点确认后删除，未确认的从收到起最多保留 48 小时。两者不自动切换。
5. hub 主站只管理入口绑定、权限与用量等元数据。托管接收方即使在节点在线时也能读到请求头和正文，持有入站共享密钥时还可能伪造请求。启用前必须[说明并取得确认](spec/integrations.md#32-用户如何选择和切换)，展示运营者、凭据用途、保留上限、过期和拒收风险。退出时可取回或删除积压。

**取舍**

- **逐个平台写进 daemon 和 Web** 会让增补平台依赖核心发版。现有能力可供其他平台复用。新的托管验证方式仍需接收服务明确支持。
- **让插件冒充已配对的 SDK 客户端或 agent** 会给它超出收发所需的接口。插件使用独立的标准输入输出协议，不签发设备身份。
- **只做透传** 无法在节点离线时完成 TLS 握手。**全部托管** 又会让所有用户都得信任接收服务。保留两种入口，分别承担证书与隧道管理、托管校验与存储的成本。先在自建环境验证。控制域名和证书的运营者仍需信任。
- **复用 hub 的设备队列** 无法完成第三方回调验证，且 [ADR-21](#adr-21-hub-离线队列默认关闭) 讨论的设备信封队列当前尚未实现。托管服务独立部署，hub 主站不接收、解析、记录或存储回调内容。
- **进程内动态库** 受语言、二进制兼容和崩溃影响。独立进程可复用各平台 SDK，代价是多一份安装、升级和进程管理工作。同一系统用户下的插件仍然能访问该用户的文件和本机 socket，只能安装信任的代码。

## ADR-93 左栏的活跃视图

**状态：已实现**，见 [spec/web.md § 3.1](spec/web.md#31-桌面-1200px)。

**背景**：跨项目看进度时，同一条会话可能同时出现在 Recent 和项目下。等审批和未读的子会话还可能藏在父会话、清单折叠或条数上限后面。

**决定**：「全部」保留原有层级和 Recent 偏好。「活跃」保留项目分组，组内把运行中、待审批、未读和当前会话逐条列出，每条只出现一次，不设最近五条的上限。其余会话和项目就地折叠，查历史不用切换视图。当前会话读完或结束后仍留在原项目下，避免用户正在看的那一行消失。

两种视图共用浏览器已有的会话摘要。双行显示用摘要里的模型和分支。摘要里没有增删行数，逐条请求 diff 会让打开侧栏的开销随会话数增长，因此不在这里请求。

**周期项的例外**。定期巡查每次都会产生新会话，连续几次未读就会挤占「活跃」视图。已知来自周期项的会话默认折叠，只有等审批或当前打开时展开列出。来源取自本节点已有的清单缓存，缺失时按普通会话显示，避免逐条请求清单项或漏掉人派出的任务。

---

## ADR-94 官方插件放到独立仓库

**状态：下面「顺序」的第 1、2 步已实现。第 3、4 步的细节待确认，未实现。** 后两步的设计见[插件接口 § 8](spec/integration-plugins.md#8-分发升级和第三方插件)。

**背景**

[ADR-92](#adr-92-平台插件与-webhook) 的插件是独立进程，安装时只认一个本地目录。但四个官方插件和 daemon 在同一个仓库，发布流程不打包它们，用户只能从源码构建。加一个平台（例如 GitLab）要走主仓库的流程，第三方作者也没有可以照着做的仓库。

插件还没有随任何版本发布过（v0.6.7 不含），现在搬没有兼容负担。搬之前有四件事要处理：

- 接收服务用插件 crate 里的函数验证回调。
- 只能按目录安装，不能按名字安装。
- 不能原地升级。同名的包装不上，卸载又要先撤销全部连接，凭据和规则都要重配。
- 用 TypeScript 写的插件装不上，见下表。

| 写法 | 包的大小 | 每个连接的空闲内存 | 现在能装吗 |
|---|---|---|---|
| Rust（现有插件） | 2.6 MB | 3 MB | 能 |
| TypeScript，`bun build --compile` 成单文件 | 139–162 MB，五个平台都是 | 26 MB | 不能，超过 128 MiB 上限 |
| TypeScript，打包成一个 JS 文件，用机器上的 Node 运行 | 2 KB | 48 MB | 不能，宿主清空环境变量，找不到 `node` |

以上在 Apple 芯片的 Mac 上用 Bun 1.5.0 和 Node 24.18.0 测得，两行 TypeScript 用的是一个只收 GitLab 回调的试验插件。

把 Node 的绝对路径写进那个 JS 文件的第一行，它就能装到真实节点上：令牌错误返回 401，正确的回调返回 200，同一条评论投递两次只产生一条待处理。所以协议本身不限制语言，缺的只是启动方式。

**决定**

1. 新建公开仓库 `anycon-ai/anycon-plugins`，放官方插件、一个 TypeScript 示例和第三方插件索引。主仓库保留协议类型、宿主、接收服务和接口文档。
2. 官方插件都用 Rust 写，包括新加的 GitLab。现有四个带着提交历史原样搬过去。
3. 验证回调的代码留在主仓库，单独成为 `crates/webhook-verify`，接收服务和插件仓库共用。插件仓库用 git 依赖引用它和 `anycon-protocol`，固定到主仓库的版本标签。下次发版之前没有合适的标签，先固定到提交。
4. 清单增加可选的 `runtime = "node"`。写了它，`entry` 就是一个打包好的 JS 文件，由 daemon 找到机器上的 Node 来运行。不写就和现在一样，是可执行文件。
5. TypeScript 只提供一个示例，放在插件仓库的 `examples/typescript`，给第三方作者照着写。不单独发布 SDK。
6. 可以按名字安装和原地升级。升级保留连接、凭据和规则，每次都由人确认，不自动升级。
7. 第三方插件的代码留在作者自己的仓库，索引里只收一个条目：来源仓库、版本、下载地址和 SHA-256。收录只核对来源、摘要和清单，**不审计代码**，安装时要写明这一点。

**原因**

- **官方插件用 Rust**：包小，不要求用户装 Node，几个平台共用一套请求和重试判断。现有四个的这部分已经有测试，改写要全部重新验证，换不来新功能。
- **支持 TypeScript**：接口的 TS 类型会随 `@anycon/protocol` 发到 npm，Rust 的协议 crate 没有发布到 crates.io。一个 JS 文件各平台通用，不用按平台构建，源码也能直接读。
- **用机器上的 Node，不自带运行时**：自带的话每个插件都要 140 MB 左右。
- **所有官方插件放一个仓库**：共用代码、发布流程和索引。
- **第三方只收条目**：作者自己发版，不用等我们评审。代码合进官方仓库，会让人以为我们审过并且在维护。

**否掉**

- **官方插件改写成 TypeScript。** 好处是只有一套工具链，也不用按平台构建。代价是所有用户都要先装 Node，每个连接多占约 45 MB 内存。
- **提高 128 MiB 上限，直接装 Bun 编译的单文件。** 装五个插件要占 700 MB 以上。
- **从任意地址直接安装。** 没有固定的摘要可以核对。可以先下载，再按目录安装。

**顺序**

1. 拆仓库：建新仓库，搬四个插件，主仓库留下 `crates/webhook-verify`，改文档。用法不变，仍从源码构建、按目录安装。
2. `runtime = "node"`、TypeScript 示例和 GitLab 插件。GitLab 首版用轮询，收 MR 打开、合并、关闭、批准和流水线失败，以及 MR 评论里的 `/anycon`，可以回复原 MR。不用 `/todo`，因为 GitLab 自己有这个命令，会截走整行。
3. 按名字安装和原地升级。
4. 索引向第三方开放。

**代价 / 限制**

- 改接口要动两个仓库：先改主仓库，插件仓库再更新引用的提交。
- 没有装 Node 的机器用不了 TypeScript 插件。
- 插件仍以当前用户的权限运行，能读写这个用户的文件。收录和摘要都不能证明代码可信。
- 托管接收只支持接收服务认识的验证方式。第三方插件可以用轮询、自管反代或在线透传。
- 按名字安装时，节点会访问 GitHub。做第 3 步时要同时改 `docs/privacy.md`、`docs/privacy.zh-CN.md`、`SECURITY.md`、`docs/integrations.md` 和两份 README。

---

## ADR-95 hub 和 Web UI 单独编号、单独发布

**状态：已实现。** 第一个单独发布的 hub 是 `2027.1.0`（2027-01-02）。

hub（含 Web UI）和 anycon（daemon、CLI、SDK）各有版本号、各自发布，hub 用 `2027.1.0` 这种年月格式。

**背景**

hub 镜像、五个平台的 `anycon`、两个 npm 包和 Homebrew formula 共用一个版本号，推一个标签就全部重新发布（[ADR-38](#adr-38-发布原生-runner-上的矩阵构建不用-cargo-dist)）。Web UI 嵌在 hub 里，所以改一处界面也要发一整版。

v0.6.0 到 v0.6.8 之间，合进 main 的代码改动有 84 个：

| 改到的地方 | 个数 |
|---|---|
| 只有 Web UI | 47 |
| Web UI 和 daemon、CLI、SDK、协议都有 | 19 |
| 有 daemon、CLI、SDK 或协议，没有 Web UI | 13 |
| 只有 hub 服务端，或 hub 服务端加 Web UI | 1 |
| 只有 CI、测试或打包 | 4 |

v0.6.2 只改了 `web/`，照样重新构建了全部产物。流水线跑了 27 分钟，其中镜像只要 8 分钟。节点也会提示升级，而这一版对节点没有任何变化。

**决定**

1. **两条发布线。**

   | | anycon | hub |
   |---|---|---|
   | 内容 | daemon、CLI、`@anycon/protocol`、`@anycon/sdk` | hub 服务端、Web UI、预览运行时 |
   | 版本号 | 语义化版本，接着 `0.6.8` 编 | `<年>.<月>.<当月第几次，从 0 数>`，如 `2027.1.0` |
   | 版本号写在 | 根 `Cargo.toml` 的 `[workspace.package]` 和两个 npm 包 | `crates/hub/Cargo.toml` 的 `[package]` |
   | Git 标签 | `v0.6.9` | `hub-v2027.1.0` |
   | 流水线 | `release.yml` | `release-hub.yml` |
   | 产物 | 五个平台的二进制、安装脚本、npm 包、Homebrew formula | 镜像 `ghcr.io/anycon-ai/hub`（amd64、arm64） |
   | 更新记录 | `CHANGELOG.md` | `CHANGELOG-hub.md` |

2. **Web UI 仍然嵌在 hub 里**，一起构建，共用一个版本号。它的代码还是由 hub 下发，[ADR-32](#adr-32-如实声明web-客户端代码由-hub-下发) 的信任前提不变。
3. **anycon 的标签和流水线文件名不变，新的只给 hub。** 已经装好的节点自更新时，只接受 `release.yml` 在 `v<版本>` 标签上构建的包（[ADR-70](#adr-70-daemon-更新用-github-来源证明离线校验并在启动失败时回滚)）。改了文件名或标签前缀，这些节点就不能自更新了。npm 的 trusted publisher 也绑定了这个文件名。
4. **hub 的 GitHub Release 不标 latest。** 安装脚本、README 和 Web UI 里的安装命令都从 `releases/latest/download/` 下载，所以 latest 必须一直是 anycon 的版本。
5. **镜像标签是 `<版本>` 和 `latest`**，预发布版只有 `<版本>`。不再提供 `<主>.<次>`：换成年月之后，这种标签过了当月就不再更新。已有的 `0.6` 停在 0.6.8。
6. **每版 hub 写明支持的最低节点版本。** 写在 `crates/hub/Cargo.toml` 的 `[package.metadata.anycon] min-node-version`，流水线把它放进发布说明。起始值是 `0.5.1`，由下面的实测得出。反过来，节点的某个功能要更新的 hub 才能用时，写在 anycon 的更新记录里。
7. **CI 补上跨版本测试**（`scripts/cross-version.sh`），接在 e2e 之后，两个方向都测：
   - 当次构建的 hub 和 Web UI，配最低支持的节点和最新发布的节点，各跑一遍 `happy-path.spec.ts`。
   - 当次构建的节点，配最新发布的 hub，跑 SDK 端到端测试里的基本流程。

**实测**

2027-01-01 在 macOS arm64 上测，agent 是 mock。

| hub | 节点 | 结果 |
|---|---|---|
| main（v0.6.8 之后），带 Web UI | 0.5.0 | 不通过，停在配对 |
| main（v0.6.8 之后），带 Web UI | 0.5.1、0.5.3、0.6.0、0.6.4、0.6.8 | 通过：登录、配对、建项目、发消息、审批、看历史、第二台设备 |
| 0.6.0，不带 Web UI | 0.6.8 | 通过：SDK 基本流程 15 项 |

节点用的是 GitHub Releases 上的二进制，hub 是从源码构建的。0.5.1 换了加密前的消息格式，新旧不互通（[ADR-78](#adr-78-rpc-消息先独立压缩再-noise-加密)），所以更早的节点配不上现在的 Web UI。文档原来写的「兼容相邻一个 minor」对 0.5.0 不成立，写着由 CI 跑的兼容矩阵也没有对应的任务。

表里每一格用时都在 20 秒以内，不通过的那格除外，它要等到超时。其他版本，以及 Linux 和 Windows 上的节点，没有测过。

**原因**

- **按部署的单位分版本。** hub 由运营者部署，`anycon` 装在每台节点上，两者本来就不会同时升级。
- **hub 服务端和 Web UI 不用再分。** 服务端改得很少，v0.6.1 到 v0.6.8 的 8 个版本里有 5 个完全没动，跟着 UI 一起发几乎没有代价。管理接口也是按「调用方是同一个版本的 Web UI」设计的，改结构时不留旧字段（[ADR-68](#adr-68-管理控制台概览账号审计系统分开采样和计数器在-hub-里)）。
- **年月格式不会和 anycon 混淆。** 界面上会同时出现 hub 和节点的版本。两边都是 `0.x` 的话，看上去像节点落后了几版，其实两个数字没有关系。
- **换编号没有兼容负担。** 这个仓库里没有代码拿 hub 的版本号做判断，它只用来显示。

**否掉**

- **把 Web UI 从 hub 里拆出来，由 hub 在运行时加载。** 构建还能再快几分钟，但会出现「新 UI 配旧 hub」，要加版本检查、回退和交叉测试。
- **把 Web UI 放到单独仓库。** 上面有 19 个改动同时动了 Web UI 和节点那边，拆开之后都要两个仓库配合着改。
- **给 Web UI 单独的域名或 CDN。** 设备密钥存在浏览器里，按域名隔离，换了域名所有人都要重新配对。能改前端代码的人也多了一方。
- **hub 沿用 `0.x`，从 0.7.0 接着编。** anycon 迟早也会到 0.7.0，同一个数字会指两样东西。
- **不拆，公共 hub 直接用 main 的 `sha-` 镜像。** 应急可以，但它只有 amd64，界面上的版本号不变，自建的人也拿不到正式版。

**代价 / 限制**

- 同时改到 Web UI 和节点的功能要发两次，先 hub 后 anycon。Web UI 按节点报告的能力决定显示什么，先发 hub 不影响旧节点。
- 年月格式看不出有没有不兼容的改动。有数据库迁移、配置改动或提高了最低节点版本时，要写在那一版更新记录的开头。
- **自建 hub 的人少了一个提示。** 现在节点提示新版本时，人会想到把 hub 也升级。以后这个提示只说 anycon（[ADR-57](#adr-57-daemon-每天向-anyconai-检查一次新版本只提示不下载)），要知道 hub 出了新版得关注 GitHub Releases。先只在文档里写明。以后要提示的话，可以让 `releases.json` 带上 hub 的版本，由节点顺带告诉人，那要另做设计。
- 跟着 `0.6` 镜像标签的部署不会再收到更新，要换成 `latest` 或具体版本。
- Web UI 更新得更勤，浏览器里「有新版本」的横幅也会更常出现。
- 换成年月之后不好再改回去。

**顺序**

1. 改代码（已完成）：
   - `crates/hub/Cargo.toml` 写上自己的版本号和最低节点版本。
   - `web/scripts/release-version.ts` 读它，`docker/hub.Dockerfile` 的 web 阶段只复制这一份清单。
   - `release.yml` 去掉镜像，新增 `release-hub.yml`。
   - 新增 `scripts/cross-version.sh`，`ci.yml` 两个方向都跑。
2. 在 Actions 页面把两条流水线各试跑一遍，再发第一个 hub 版本，升级公共 hub（已完成）。步骤见 [release-hub.md](release-hub.md)。
3. 把两份 README 和 `docs/` 里的镜像示例换成新版本（已完成）。
4. 仓库之外，在下一次发 anycon 之前改好（已完成）：公共 hub 的部署手册把「升级 hub」和「更新 `releases.json`」分成两件事，更新 `releases.json` 的脚本不能再要求公共 hub 和要公布的版本同号；官网的自建文档改镜像标签。
