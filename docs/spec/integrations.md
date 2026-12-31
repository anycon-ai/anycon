# 平台插件与 Webhook

[接入指南](../integrations.md)有可执行的配置示例和自建部署步骤。[插件接口](integration-plugins.md)面向平台作者。设计取舍见 [ADR-92](../decisions.md#adr-92-平台插件与-webhook)。

首版面向自行构建和部署的用户。**平台插件负责收发，节点掌握规则和任务。** 节点缺省不安装插件、不开监听端口，也不在公网登记地址。启用收件不会开放远程执行权限。

## 1. 三条日常路径

| 目的 | 配置 | 实际结果 |
|---|---|---|
| 在群里看到 CI 失败 | GitHub 连接限定仓库，规则限定工作流 ID 和 `conclusion=failure`，目标选已授权的飞书群或 Telegram 话题 | 一次运行尝试只排一条提醒。群里看到配置的来源别名和事件名。仓库标题、提交信息和日志留在原系统 |
| 从评论或聊天收下任务 | 连接限定仓库或聊天、发送者和命令。添加 `inbox` 规则 | 收到 `/todo 修复导出时的乱码` 时出现在「待处理」。用户核对并编辑后才生成个人清单项，派发仍需单独操作 |
| 离开电脑后跟进 | 用 `notice.*` 规则向已授权目标发送节点通知。对有回复能力的外部请求，在 Anycon 确认原帖和全文后回复 | 发送队列记录结果。平台上的收件人不能借此批准权限、执行命令、决定验收结果或改换回复目标 |

## 2. 现有代码能复用什么

| 现状 | 对设计的影响 |
|---|---|
| [数据归属](../architecture.md#4-数据归属)和 [hub 规格 § 1](hub.md#1-一条判据) 把内容留在节点和客户端。Web UI 代码由 hub 下发 | 插件、业务规则、发信凭据和发送队列放在节点。选择离线暂存才会额外信任独立的接收服务，授权它验收和暂存外部回调。hub 主站只管理入口元数据。GitHub 登录不会给插件仓库权限 |
| [`Notifier`](../../crates/daemon/src/notify.rs) 决定何时提醒，[`Peers`](../../crates/daemon/src/peers.rs) 再按设备走直连或 hub。大多数类别有 60 秒去重，`flow_waiting` 和 `enroll_requested` 例外 | 在按设备发送**之前**取一次允许外发的通知。没人配对也能向配置的目标投递。不能靠订阅某一台设备的通知或 `session.watch` 收齐事件 |
| [会话收尾](../../crates/daemon/src/sessions.rs) 会等后台工作和积压消息，处理 `follow_up`，并抑制运行中流程的逐步完成提醒。[流程等待](../../crates/daemon/src/flows/notice.rs) 有独立条件 | 复用已有的通知判定。不能把每条 `turn_done` 都当作任务完成。工作是否通过验收以人的操作为准 |
| [worktree 轮询](../../crates/daemon/src/sessions/wt.rs) 约每 10 分钟一轮、最多 20 个候选，围绕自动归档和 Twin 的指定会话。[Twin](../../crates/daemon/src/twin.rs) 按 PR 快照比较状态，只用结构化信息 | 仓库级 webhook 独立工作。首版不更新 `twin_pr`，不调用 `pr_observed`，不直接归档或唤醒 Twin。轮询继续服务原功能，避免两个生产者重复触发 |
| [清单](../../crates/daemon/src/todos.rs) 有 `unreviewed`，但[派发](../../crates/daemon/src/todo_dispatch.rs)和[流程启动](../../crates/daemon/src/flows/start.rs)有自己的收下语义，[会话代办](../../crates/daemon/src/on_behalf.rs)还会识别开轮人 | 外部来信先单独保存，收下前没有可派发的 todo。不能把插件伪装成本机 CLI、MCP、已配对设备或已确认的用户 |

## 3. 一台节点怎样收发

```text
外部平台 ── HTTPS ┬─ 自管反代 → 节点回环监听 ────────────────────┐
                  ├─ 在线透传 → 出站隧道 → 节点解开 HTTPS ─────┤
                  └─ 托管接收 → 验证 → 加密暂存 → 节点领取 ────┘
                                        ↓
节点插件验证、解析 → daemon 核对来源与规则 → SQLite 去重并保存
    ├─ 收件规则 → 外部来信 → 人收下 → 清单 → 现有派发 / 流程
    │                         └─ 人确认回复 → 原连接和原帖
    └─ 转发规则 → 发送队列 → 目标插件 → 指定收件人
节点通知 ───────→ 发送队列
```

- **插件**声明平台能力。一份插件可建多个**连接**，分别绑定不同账号、仓库或机器人。插件报告的同一账号标识在同一节点内只能绑定一次。多个节点不会自动共享凭据或积压。
- **规则**选择来源、事件、筛选条件和动作。发送操作只需能向外联网。GitHub、飞书和 Telegram 的官方插件通过 HTTP 回调收消息，GitLab 插件由节点主动轮询，不需要回调地址。
- **自管反代**只需转发 `POST /hooks/v1/<随机标识>` 到专用回环端口。随机路径用来找到对应连接，仍须验证来源。它与[本地直连](daemon.md#28-本地直连)、预览、daemon socket 和 hub 主站分开。
- 插件协议也允许插件自己维护游标和连接，详见[主动收取](integration-plugins.md#42-轮询和长连接)。同一机器人只配置一个逻辑消费者。

### 3.1 在 hub 登记公网入口

**适合能连出、没有公网 IP 的开发机。** 节点先与 hub 配对。运营者可以提供下面一种或两种入口。机器主人逐连接选择，掉线或升级都不会自动转成托管。仅发送消息时无需登记。

| 通过 hub 接收 | 在线透传 | 托管接收与离线暂存 |
|---|---|---|
| 适用情况 | 机器通常在线，希望回调在本机解开 | 机器会休眠或关机，希望回来后能收取事件 |
| 谁解开 HTTPS | 节点上的 daemon。正常透传时中转方可见连接元数据 | 独立接收服务。**即使节点在线**，运营者也能读请求头和正文，并持有入站验证所需的凭据 |
| 平台何时得到业务事件的成功响应 | 节点验证并写入本机数据库后 | 接收服务验证并持久化加密副本后。此时节点可能还没收到 |
| 节点离线时 | TLS 连接失败，不暂存。能否补回取决于平台 | 接收服务继续收件，节点上线后主动拉取。自收到事件起最多保留 48 小时，满额拒收新事件 |
| 回调地址示例 | `https://<节点标签>.pass.hooks.example.net/hooks/v1/<随机路径>` | `https://inbox.hooks.example.net/hooks/v1/<随机路径>` |

```text
登记      daemon ──已认证的出站连接──→ hub 绑定节点、入口和模式
在线透传  平台 ──TLS──→ 四层入口 ══反向隧道══→ daemon 终止 TLS 并确认
托管暂存  平台 ──TLS──→ 接收服务终止 TLS 并确认 ←── daemon 拉取并确认落库
```

**登记和撤销。** hub 只允许有效的 daemon 为自身登记。主站保存账号、节点、入口 ID、模式、透传主机名和授权元数据。平台、仓库、聊天、回调路径、入站验证密钥、事件正文和发送队列不交给 hub 主站。入口 ID、随机路径和管理凭据分别生成。用户也可以通过账号的[入口管理 API](hub.md#14-webhook-入口登记)在节点丢失时撤销入口。

**在线透传。** 运营者给节点分配专用子域名。独立入口按 [TLS ClientHello 的 SNI](https://nginx.org/en/docs/stream/ngx_stream_ssl_preread_module.html) 选择节点已建立的反向 WebSocket 连接。每个外部连接独占一条二进制流。daemon 持有 TLS 证书和私钥，核对 SNI、Host、请求方法和路径。只处理 Webhook，不能从外部指定本机端口或转发到任意 URL。无可用连接时无法完成 TLS 握手。管理 DNS 和证书的人仍可能改接流量，开放给不可信租户还需评估滥用风险。透传域名由原节点保留，撤销后不转给另一节点。

**托管接收。** 使用独立域名、进程、凭据和存储的接收服务，可与 hub 由同一方运营。节点确认后直接向接收服务登记路径、验证配置和暂存公钥。接收方可以读取完整回调，并能使用获准的入站共享密钥伪造请求。节点在线时也走同一队列。daemon 主动拉取，插件再次验证，节点处理完再确认删除。具体见[托管接收约定](integration-plugins.md#43-托管接收)。

**与其他隧道和队列的关系。** [预览隧道](../protocol.md#11-预览隧道)依赖浏览器和 Noise 握手，第三方回调不走该通道。[设备离线队列](../protocol.md#72-可选hub-离线队列)处理设备之间的加密信封，Webhook 暂存独立于该选项和 [ADR-21](../decisions.md#adr-21-hub-离线队列默认关闭)。

### 3.2 用户如何选择和切换

本机 CLI 先向服务取得可用能力。启用公网接收要求在终端确认，**回车即取消**。同意前不交付入站凭据。确认和连接版本、运营者、域名、模式相关联。托管确认还覆盖校验方式、凭据名称、告知版本、保留期和容量。服务与插件要求不一致时不能开通。Web「节点设置 → 集成」用于查询状态和风险，凭据配置和公网授权留在本机。

**在线透传的提示要点**

> 只有这台机器在线时才能收到回调。中转服务能看到来源 IP、域名和流量。你仍需信任管理域名和证书的运营者。离线期间不会暂存，可能漏收事件。

**启用托管前的提示要点**（以 GitHub 为例，CLI 显示英文原文）

> 即使机器在线，示例团队运营的 `inbox.hooks.example.net` 也会解开 HTTPS，能读取请求头和完整正文，包括私有仓库数据及本机规则会忽略的消息。它将持有此连接的 GitHub Webhook 密钥，能用该密钥伪造回调。
>
> 收件后加密暂存，节点确认后删除，最长保留 48 小时。每个入口达到 1,000 条或 64 MiB 后拒收新事件。到期或拒收可能丢失消息。节点离线期间没有任务执行或通知发送。

- 展示实际运营者和凭据**名称**。飞书服务能用 Encrypt Key 解开应用事件。Telegram 的 `secret_token` 可以验证回调，和发消息用的 bot token 分开。应用级密钥可能影响其他订阅。
- 节点缓存托管服务的最近一次状态。关注条数、密文字节数、最早到期时间、最近一次确认、拒收、过期和隔离计数，以及采样时间。节点离线时无法取得实时队列信息，未知不能按零处理。
- 切换前在平台停用旧订阅。先切回 `local`，缺省让托管入口停收并排空，或二次确认放弃积压。排空时仍可能触发有效规则。申请新模式后在平台更新地址，退出托管时轮换已交付的密钥。交接有空窗，去重仍按原连接进行。
- 紧急撤销可在账号侧执行。服务无法向 hub 核实授权时停止接收和交付，不能从网络故障推断积压已清除。要在平台侧撤销或更换共享密钥。

## 4. 首批平台与通用接口

### GitHub

- 使用[独立的 Webhook 密钥](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries)核对原始字节。按仓库数字 ID 限定来源。平台可能重复投递，投递 ID 和事件名在 HTTP 头里，插件还从正文提取业务键并检查结构。失败后可在 GitHub [手动补投](https://docs.github.com/en/webhooks/testing-and-troubleshooting-webhooks/redelivering-webhooks)。
- 支持[拉取请求、评审、工作流和评论事件](https://docs.github.com/en/webhooks/webhook-events-and-payloads)。事件名、筛选字段见 [github.toml](https://github.com/anycon-ai/anycon-plugins/blob/main/manifests/github.toml)。构建可按 `workflow_id` 和 `conclusion` 精确筛选。接收任务只解析授权用户新发的评论命令。
- 回复需要另配 GitHub App。插件为指定仓库获取[短期安装令牌](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app)，在原 Issue 或 PR 会话下[发普通评论](https://docs.github.com/en/rest/issues/comments#create-an-issue-comment)。评论可见范围由仓库决定，还可能触发 [`issue_comment` 工作流](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#issue_comment)。GitHub 登录不授予这一能力。

### GitLab

- 节点用项目令牌定时读取 [Events API](https://docs.gitlab.com/api/events/) 和[流水线列表](https://docs.gitlab.com/api/pipelines/)，不需要公网入口，也不用在 GitLab 上建 Webhook。自建和内网实例只要节点能访问就行。
- 收 MR 打开、合并、关闭、批准和流水线失败。授权用户在 MR 里发 `/anycon …` 会进入待处理，可以在原 MR 下回复。GitLab 自己有 [`/todo` 命令](https://docs.gitlab.com/user/project/quick_actions/)，会执行掉整行而不保存评论，所以不用它。节点关机期间的事件，开机后补取最近 7 天的。
- 设置和行为细节见 [GitLab 插件说明](https://github.com/anycon-ai/anycon-plugins/blob/main/docs/gitlab.md)。

### 飞书

- [群自定义机器人](https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot?lang=zh-CN)使用带签名的 Webhook，只能向其所在群发消息。完整 URL 是凭据。
- 应用机器人使用 [`im.message.receive_v1`](https://open.feishu.cn/document/server-docs/im-v1/message/events/receive)，核对租户、应用、聊天和用户。群里要明确提及该机器人。按平台要求处理[验签与解密](https://open.feishu.cn/document/server-docs/event-subscription-guide/event-subscription-configure-/encrypt-key-encryption-configuration-case)。部署时检查[地址验证](https://open.feishu.cn/document/event-subscription-guide/event-subscriptions/faq)能在 1 秒内返回 challenge，[普通事件](https://open.feishu.cn/document/uAjLw4CM/ukTMukTMukTM/event-subscription-guide/event-subscriptions)能在 3 秒内得到 HTTP 200。网络和冷启动可能使平台超时。
- 发送时按配置[发到聊天](https://open.feishu.cn/document/server-docs/im-v1/message/create)或[回复原消息](https://open.feishu.cn/document/server-docs/im-v1/message/reply)。App Secret 只在节点使用。

### Telegram

- 每个 bot 在 [`getUpdates` 和 Webhook](https://core.telegram.org/bots/api#getting-updates) 中二选一。首版使用 [`setWebhook`](https://core.telegram.org/bots/api#setwebhook) 和独立 `secret_token`。该密钥验证请求头，不签正文。平台最多保留 24 小时的待取更新，和已成功交给托管服务的 **48 小时**分开计算。
- 支持私聊 `/todo …` 和[明确发给本 bot 的群命令](https://core.telegram.org/bots/faq#what-messages-will-my-bot-get) `/todo@my_bot …`。按 bot、聊天、话题和发送者限定。使用 [`sendMessage`](https://core.telegram.org/bots/api#sendmessage) 发送纯文本，回复绑定原消息和话题。请求路径含 bot token，禁止记录 URL。

### 通用 HTTP Webhook

现有插件协议可承接新平台的自定义验签、收取和发送代码。任意出站 URL、[Standard Webhooks](https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md) 和第三方托管验证器尚未提供。新插件可先使用自管反代或透传，托管需接收服务支持其验证器。

## 5. 规则、收件和回信

### 5.1 规则由人设置

每条规则选择一个事件。平台事件指定来源连接，字段按插件声明**全部精确匹配**。节点通知用 `notice.*`，作用范围是本节点，无平台来源。动作是送入待处理，或给已授权的连接排一条固定格式的提醒。同一目标只排一次。没有配置规则时，连接不会自行创建任务或把消息发往其他平台。

托管事件绑定接收时该来源的授权。添加、移动、修改、删除规则，或重配、暂停、撤销发送目标时，节点在本机事务提交后立即向受影响的托管入口同步授权。每个入口单独更新，前台合计最多等 3 秒，未确认的由后台重试。状态会提示未同步和已跳过的旧授权事件。其他来源的授权不受影响。

### 5.2 收下之前与之后

外部来信在节点单独保存，未收下时不能派发。人可忽略、编辑或收下。重复收下返回已有的清单项。收下时不带 `description`，清单项正文用来信原文；显式传空串则正文为空。收下后清除原始来信正文，保留来源、清单关联和获准的原帖标识。重配连接、删除关联清单或撤销授权后不能借旧绑定改发到新目标。没有自动回执，也不向任何会话追加提示词。

### 5.3 什么会离开节点

自动发送的只有预先写好的来源别名和事件标签，或固定的通知摘要。首版节点通知为 `permission_requested`、`turn_finished`、`error`、`session_idle`、`follow_up`、`twin_question`、`flow_waiting`，规则名加 `notice.` 前缀。发送不会附带历史、文件、审批内容或工具参数。人工发送和回复以用户确认的正文为准。平台可能解析提及或链接，收件方能保留副本。

## 6. 产品入口与代码归属

| 入口 | 职责 |
|---|---|
| [本机 CLI](../../crates/cli/src/integration_cmds.rs) | 检查和管理插件、设置连接与规则、授权入口、主动发送 |
| [Web](../../web/src/features/integrations/) 和 [SDK](../../packages/sdk/src/node.ts) | 读取状态和待处理，核对来源，收下、忽略、回复，暂停本机模式下的连接 |
| [daemon](../../crates/daemon/src/integrations/) | 管理进程和本机凭据，检查来源和规则，持久化、重试和审计 |
| [hub](../../crates/hub/src/http/webhook.rs) | 管理入口的归属、授权和撤销 |
| [接收服务](../../crates/webhook-receiver/) | 路由加密流量，或根据托管授权验证和暂存回调 |

## 7. 分期与验收

首版覆盖本地安装、四个插件、三种回调路径、结构化转发、人审收件、原帖回复与投递状态。验收包括错签、权限变化、重投、并发收下、离线重启、到期、撤销和租户隔离，见[插件验收](integration-plugins.md#7-怎样证明下一个平台接得进来)。

后续候选包括直接使用飞书长连接、Telegram 长轮询、GitHub 工作流轮询、脱离节点的队列状态查询、自动证书管理、签名插件目录与通用 Webhook。公共托管服务另需独立评估域名隔离、运维和滥用控制。
