# codex adapter

驱动 `codex app-server`（stdio，**换行分隔的 JSON-RPC，省略 `jsonrpc` 头**）。**不用 `codex exec`**：它在无头模式下写死
`approval_policy = never`，无法把审批交给人，而审批是 anycon 的核心场景（ADR-26）。v0.1 **每个 anycon 会话一个 `codex app-server`
子进程、进程里一个 thread**（ADR-26 修订）：env 按会话生效、一个会话卡死不连累别的、和 `AgentHandle` 一一对应；空闲回收与
Claude Code 相同（`sessions.idle_timeout` 后进程退出，下次 `send` 用 `thread/resume`）。规格见 `docs/spec/daemon.md` § 5–9。

下面的「实测」除特别注明外都来自本机的 `codex-cli 0.157.1`（2026-10-12）；子 agent、MCP elicitation、上下文压缩、用量口径那一节
（「子 agent、MCP elicitation、压缩上下文」）是 `codex-cli 0.164.0`（2026-10-26）的实测；「0.165 / 0.166 的变化」一节是 `codex-cli 0.166.0`（2026-11-02）的实测，
`real_codex.rs` 的全部用例（除了要登录的 `real_logged_in_turn`）在 0.166.0 上通过；「0.168–0.172 的变化」一节是 `codex-cli 0.172.0`（2026-12-01）的实测，`real_codex.rs` 的全部用例（含 `real_logged_in_turn`，走自定义提供方）在 0.172.0 上通过。app-server 官方标注 experimental，字段会变，所以：
线上格式只手写用到的子集（`wire.rs`，未知字段忽略、未知通知 / item 类型丢弃并 `debug!`）；CI 用
`codex app-server generate-json-schema` 生成的 schema 校验全部 fixture 和 adapter 实际发出的每一条消息（见「测试」）。

| 模块 | 职责 |
|---|---|
| `probe.rs` | 找二进制、版本门槛（≥ 0.157.0）、`codex login status`、拉起 app-server 取模型和认证（`initialize` → `model/list` → `config/read` → `account/read`）、cheap 探测沿用认证判定（`AuthMemo`）、诊断字段 |
| `models.rs` | `model/list` / `config/read` → 模型表（**不内置任何模型 id**） |
| `process.rs` | 会话设置 → `thread/start` / `thread/resume` / `turn/start` 的参数；模式映射；值校验 |
| `rpc.rs` | 行分类（响应 / 服务端请求 / 通知）、请求 / 响应对应（`RpcClient`，探测与会话共用）、超长行的「预览」分类（`classify_oversize`） |
| `wire.rs` | 线上格式的 serde 子集 |
| `translate.rs` | 通知 / 服务端请求 → `AgentEvent`（纯同步状态机，直接回放 JSONL 测试）；按 `threadId` 把子 agent 的通知和主 turn 隔开 |
| `permissions.rs` | 审批 / 提问 / MCP elicitation ↔ `PendingPermission` / `PermissionDecision`（含表单答案的类型转换）；不支持的服务端请求怎么答 |
| `tools.rs` | thread item → category / 标题 / `ToolCallDetail`；补丁的 unified diff |
| `handle.rs` | `AgentHandle`：进程 + 读 stdout 的任务 + 事件转发任务；握手、send / steer / respond / cancel / set_settings / shutdown |

## 命令行与环境

```
codex app-server        # 默认 --listen stdio://，不加别的参数
```

cwd = 会话 cwd；环境 = `SpawnRequest.env` **原样**（daemon 已合并登录 shell 环境、`agents.codex.env`、白名单过滤后的会话 env）。
`config.agents.codex.command` 可以是绝对路径或带前置参数的字符串（`codex --profile x`，前置参数放在 `app-server` 之前）。
子进程在**自己的进程组**里，stdout 单行上限 8 MiB，stderr 只留尾巴（报错用），关闭 = 关 stdin → 等 300 ms → SIGINT → 5 秒 → SIGKILL（整个进程组），
leader 一退出就清整个进程组——都来自 `common/child.rs`，和 Claude Code adapter 一样。实测 app-server 对 stdin EOF 和 SIGINT 都是 20 ms 内退出码 0。

找二进制与 Claude Code 相同（`common/bin.rs`）：`config.command` → `which -a codex`（daemon 环境的 `PATH`，只认绝对项）→ 已知目录
（含 `~/.nvm/versions/node/*/bin`）；逐个跑 `--version`（2 秒，`ANYCON_VERSION_TIMEOUT_MS` 可调）取第一个能跑的。`codex --version` 输出
`codex-cli 0.157.1`。

## 版本

最低 **0.157.0**（`MIN_CLI_VERSION`，本机验证过的版本），没有上限；最近一次验证的是 0.172.0。更老 → `unsupported_version`，hint `npm i -g @openai/codex@latest`；
没装 → `not_installed`，hint `npm i -g @openai/codex`。版本解析不出来只 warn，不挡。

## 认证判定（`account/read` 为准，`codex login status` 兜底）

**`codex login status`**（文字在 **stderr**，stdout 是空的）本机实测：

| 情况 | 退出码 | stderr |
|---|---|---|
| 已登录（API key） | 0 | `Logged in using an API key - sk-test-***l-key`（codex 自己打码） |
| 已登录（ChatGPT） | 0 | `Logged in using ChatGPT`（本机没有 ChatGPT 登录，未实测） |
| 未登录 | 1 | `Not logged in` |
| `auth.json` 损坏 | 1 | `Error checking login status: expected ident at line 1 column 2` |

退出码 0 → 已登录；退出码 1 **且**文字是 `Not logged in` → 未登录；其余（超时、`auth.json` 损坏、不认识的输出）→ unknown。

**权威判定是 app-server 的 `account/read`**（稳定版 schema，不带 `refreshToken` 就只读本地状态、不联网）：响应 `{ account?, requiresOpenaiAuth }`。
它会解析 profile、`agents.codex.command = "codex -c model_provider=…"` 这些「靠名字猜」猜不到的配置，也分得清「自定义提供方但经代理走 OpenAI 登录」。
本机三种情形都实测了（录制在 `tests/fixtures/codex/account_read_*.json`）：

| 情形 | `account/read` | 判定 |
|---|---|---|
| 空 `CODEX_HOME` | `{ account: null, requiresOpenaiAuth: true }` | `not_authenticated`（code `login_required`，hint `codex login`） |
| 配了自定义提供方（`requires_openai_auth = false`） | `{ account: null, requiresOpenaiAuth: false }` | 不挡 |
| API key | `{ account: { type: "apiKey" }, requiresOpenaiAuth: true }` | 不挡 |
| ChatGPT 登录 | `{ account: { type: "chatgpt", email, planType }, requiresOpenaiAuth: true }`（按 schema 手写，未实测） | 不挡 |

规则：`requiresOpenaiAuth = false` → 不挡；`account` 为空且 `requiresOpenaiAuth = true` → `not_authenticated`；其余按已登录。**不再按 `config.toml` 里 `model_provider` 的名字猜。**

**`account/read` 用不了时**（app-server 起不来、请求失败或超时），完整探测按这个顺序取判定：

1. `account/read`（权威）；
2. **同一个二进制路径上一次权威的判定**（`AuthMemo.authoritative`，来自 `account/read`），**且当时记下的 `login status` 和现在的相同**——`login status` 不认自定义提供方，一次 `account/read` 超时就退回它，
   会把原来好好的会话（`requiresOpenaiAuth = false`，`login status` 却说未登录）一下子挡成 `not_authenticated`。沿用时**不改记录**（还是原来那条权威判定），所以
   连着几次 `account/read` 失败也不会「渐渐变成 `login status` 的判定」，cheap 探测照旧比较 `login status` 有没有变；二进制路径不同的记录不算；
3. `login status`：**只有「已确认未登录」才挡**，unknown 不挡（这一档的判定不权威，下一次 cheap 探测会再问 `account/read`）。

`login status` 变了（用户刚 `codex login` / 退出）时**不用第 2 档**：旧判定很可能就是错的（刚登录后点「刷新」而 `account/read` 恰好超时，还显示未登录；反方向则显示可用、拉起时才失败），
直接用刚读到的 `login status`，并把记录换成这次的（不权威，下一次 cheap 探测会再问 `account/read`）。cheap 探测就是因为 `login status` 变了才来问 `account/read` 的，所以同理。

**完整探测**在 `config/read` 之后调 `account/read`（同一个 app-server 会话里，顺手的事）。**cheap 探测**（`probe_interval` 的周期探测）只跑 `login status`：
结果（已登录 / 未登录 / unknown）和上一次一样 → 沿用上一次的判定，不拉起 app-server；不一样（登录了 / 退出了）→ 拉起 app-server **只补跑 `account/read`**（不拉模型列表）。
「上一次」存在 **adapter 实例里的 `AuthMemo`**（`CodexAdapter.auth_memo`：二进制路径、`login status` 的结果、判定、判定是否来自 `account/read`）——`anycon_adapters::all()` 里的实例在 daemon
的整个生命周期里是同一个，所以不需要 `previous` 里的诊断字段。没有记录（daemon 刚启动、换了 adapter 实例）、`previous` 为空、二进制路径变了、或上一次的判定不是来自 `account/read`（退回 `login status` 得出的判定不权威），
都按「不一样」处理，再问一次 `account/read`。已知取舍：`login status` 没变、而 `config.toml` 改了提供方（`account/read` 的答案会变）时，cheap 探测不会发现，要等下一次完整探测
（`agent.list { refresh: true }`、二进制路径 / 版本变了、`agents.codex` 配置变了）。

## 模型与默认值（探测第 4 步）

在 `ctx.scratch_dir` 下拉起 `codex app-server`：`initialize` → `initialized` → `model/list`（翻页，`includeHidden: false`，再跳过 `hidden`）→
`config/read` → `account/read`，然后关掉；全程受 `ctx.deadline` 约束。

- 每个 `model/list` 项 → `ModelInfo`：`id` = `model`（缺省 `id`），`label` = `displayName`，`default` = `isDefault`；
  `supportedReasoningEfforts` → 该模型的 thinking 选项（`low … ultra` 的子集，**挂在模型上**，不同模型不同），`defaultReasoningEffort` 为默认。
- `config/read` 的 `model` 成为默认模型（列表里没有就追加一项，没有思考等级信息），`model_reasoning_effort` 成为该模型的默认等级（须在它的选项里）。
- `config.agents.codex.additional_models` 追加（不能抢默认）。`allow_custom_model` 恒为 true（Codex 的模型淘汰很快，自建网关的模型 id 更是随便）。
- **`model/list` 不需要登录**（本机实测：空 `CODEX_HOME` 也返回完整列表）。失败（没网、app-server 起不来、超时）时沿用 `previous` 的模型；
  都没有就是空列表 + `allow_custom_model`，**不会**因此把 status 打成 error。`config/read`、`account/read` 单独失败不影响模型列表（`account/read` 失败见上，退回 `login status`）。
- `cheap` 探测不拉起 app-server，模型来自 `previous`；modes / options / capabilities 每次都按当前代码重新给出。

## 账号用量

`usage.rs`（`Adapter::account_usage`，docs/spec/daemon.md § 5.8）：另起一个 `codex app-server`，`initialize` → `account/read` → `account/rateLimits/read`（`params: null`），然后关掉。不开 thread，不消耗额度；0.179.0 实测约 4 秒，录制在 `tests/fixtures/codex/rate_limits_read.json`。

- `rateLimits` 是账号级的桶；`rateLimitsByLimitId` 里带 `normalModelSlug` 的是各个模型自己的桶，排在后面、`model` 填这个模型名；别的桶分不清算什么，不报。
- 报错时看 `account/read`：不是 ChatGPT 登录（API key、Bedrock、自定义提供方）的账号没有用量窗口，返回空；是 ChatGPT 登录的按读不到处理。

## 权限模式与选项

四档权限模式（id 是 adapter 自己的，不翻译不归一）映射到 `approvalPolicy × sandbox × approvalsReviewer`：

| 模式 | risk | `approvalPolicy` | 沙箱（`thread/start.sandbox` / `turn/start.sandboxPolicy`） | `approvalsReviewer` |
|---|---|---|---|---|
| `read_only` | safe | `on-request` | `read-only` / `{type: readOnly}` | `user` |
| `workspace`（默认） | normal | `on-request` | `workspace-write` / `{type: workspaceWrite}` | `user` |
| `auto_review` | normal | `on-request` | `workspace-write` / `{type: workspaceWrite}` | `auto_review`（Codex 自己的审查子代理放行） |
| `full_access` | dangerous | `never` | `danger-full-access` / `{type: dangerFullAccess}` | `user` |

注意两处线上写法不同：`thread/start` 的 `sandbox` 是短横线字符串，`turn/start` 的 `sandboxPolicy` 是驼峰的 tagged 对象。

**不发 `writableRoots`**：`sandboxPolicy` 只带 `type`，`thread/start` / `thread/resume` 也不传任何可写目录，cwd 是 git worktree（`<项目>/.anycon/worktrees/<slug>`，ADR-34）时也一样，参数里除 `cwd` 之外和普通目录完全相同。
理由（ADR-34 第 9 条）：worktree 的 `.git` 指向主仓库的 `.git/worktrees/<name>`，把主仓库 `.git` 加进可写目录，agent 就能不经审批往 `hooks/` 里写脚本，用户之后在终端里 `git commit` 会执行它们；
`workspace` 模式下 agent 在 worktree 里 `git commit` 会写到沙箱之外的 `.git`，由 Codex 自己的提权审批处理（用户逐次批准），adapter 不预先放行。回归测试 `worktree_cwd_adds_no_writable_roots`（`process.rs`）。

其他选项：

| id | 类型 | 映射 |
|---|---|---|
| `fast_mode` | bool，缺省 false | `serviceTier`：开 = `priority`（`model/list` 里叫 "Fast" 的那档），**明确关** = `default`（标准速度），没指定 = 不传（沿用 Codex 自己的配置） |
| `model_reasoning_summary` | select：`auto` / `concise` / `detailed` / `none`，缺省 `auto` | `turn/start.summary` |

**没有声明的**（本机 0.157.1 的稳定版 schema 不支持）：

- `no_push`（「不 push、不开 PR」，docs/spec/daemon.md § 22.5）：在本机 0.169.0 上核实过，没有能验证的、按会话生效的「拒绝某类命令」的办法。`generate-json-schema` 的输出里和 execpolicy 沾边的只有审批请求里的 `proposedExecpolicyAmendment`（agent 提出「放行类似命令」，只能放行不能禁止）；`codex app-server -c` 能覆盖的是配置项，沙箱模式是文件和网络的粗粒度开关而不是命令模式；往用户的 Codex 目录里写规则文件不是 adapter 该做的事，也没法限定只对这一个会话生效。所以不声明，`todo.dispatch` 派给 Codex 时必须明确 `no_push: false`。

- `plan_mode`：`turn/start.collaborationMode` 只出现在 `generate-json-schema --experimental` 的输出里，用它要在 `initialize` 里声明
  `experimentalApi: true`。v0.1 只用稳定版接口，不声明；`kind = plan` 的权限请求因此也不会出现。`item/tool/requestUserInput` 本来只在 plan 模式下可用，
  但仍然按 `question` 实现了（实测打开 `default_mode_request_user_input` 特性时在默认模式下也会来）。
- `max_turns` / `max_budget_usd`：Codex 没有对应项，设置带它们 → `invalid_settings`。
- `structured_output` 能力标 false：`turn/start.outputSchema` 存在，但 `SessionSettings` 里没有东西可以喂给它。
- `rewind_files` false。`rewind` true，支持下文的分页对话回退。

## 握手与 thread

`spawn` **握手做完才返回**（任何一步失败都在 `spawn` 里报错，进程被清掉）：

1. `initialize { clientInfo: { name: "anycon", title: "anycon", version }, capabilities: { experimentalApi: false, optOutNotificationMethods: [...] } }`，然后通知 `initialized`。
   `optOutNotificationMethods` 让 app-server 别发不需要又可能很大的通知：`turn/diff/updated`（整个 turn 的累计 diff，每改一次文件就重发一次）、`item/fileChange/patchUpdated`、
   `remoteControl/status/changed`（真 app-server 上实测生效）。`account/rateLimits/updated` 不在其中：它很小，`usage_limit` 错误要从里面取恢复时间。
2. 新会话 `thread/start { cwd, model?, approvalPolicy, approvalsReviewer, sandbox, developerInstructions?（= system_prompt_append）, serviceTier? }`；
   续接 `thread/resume { threadId, cwd, model?, approvalPolicy, approvalsReviewer, sandbox, excludeTurns: true, serviceTier? }`
   （`excludeTurns`：不要把整段历史回给我们，daemon 自己有一份）。thread id（`result.thread.id`）作为 `agent_session_id`，随 `AgentEvent::Started` 发出。
3. **续接不上就改开新 thread，并明说**：错误里有 `no rollout found` **或 `thread not found`** 就回退到 `thread/start`。前者是 thread 在记录第一条用户消息之前（比如第一个 turn 立刻因为没登录
   而失败）没有 rollout 文件，之后再 `send` 走 resume 会失败（本机实测 `no rollout found for thread id …`）；后者是 rollout 被删 / 被 Codex 自己归档了。回退时 `Started` 带新 id，
   紧跟着发一条可恢复的 **`error { code: "agent_context_reset", recoverable: true }`**（不让 turn 失败），消息里带 Codex 的原话和「之前的上下文 agent 看不到了」——否则模型像第一次见面一样回答，用户还以为它记得。
   其它 resume 错误照常报错。
   **对话记着自己的模型提供方**：0.168.0 起（#59503）`config.toml` 换了默认的 `model_provider`，已加载的 thread 和冷续接的 thread 都接着用自己原来的提供方，不报错；
   只有 thread 的提供方在配置里**没有定义**了，`thread/resume` 才报 `-32600`，`error.data = { type: "modelProviderNotConfigured", … }`，`message` 是给人看的一句
   （0.172.0 实测：`This chat uses model provider “fake”, which is no longer configured. Restore this provider’s configuration to continue.`）。
   另有 `modelProviderMismatch`（显式传了不同的提供方；0.166 / 0.167 上换默认提供方就会报它，adapter 从不传 `modelProvider`）和 `modelProviderPolicyConflict`。这**不是**续接失败：把定义加回来就能接着用、历史都在，
   所以不退回 `thread/start`，而是 `AdapterError::AgentConfig(<message>)`，daemon 记成 `error { agent_config }`（可恢复）。按 `data.type` 以 `modelProvider` 开头识别。
4. **`system_prompt_append` 只能在 thread 创建时给**。实测 `thread/resume { developerInstructions }` 被**忽略**（rollout 里持久化的赢，请求体里仍是旧指令）。
   所以后来的改动走 `thread/inject_items`，往 thread 的历史里追加一条 developer 消息（"从现在起按下面的指令，取代之前的附加指令：…"；清掉时是「之前的附加指令作废」）。
   `ResumeHandle.launch_args.instructions_applied` 记着 thread 已经知道的文本（私有键，daemon 的 `sync_launch_args` 不碰它）：续接时和期望值不同就注入一次；
   注入失败只 warn，下次续接再试。`launch_args` 其余键（`model` `thinking` `mode` `system_prompt_append` `fast_mode` `model_reasoning_summary`）和 `SessionSettings` 同名，
   续接时**不读**它们，只取 thread id 和 `instructions_applied`。

## turn

- `send`：`interject = false` → `turn/start { threadId, input, + 覆盖项 }`，**等响应**（错误当场作为 `send` 的错误返回，没有半截 turn）；
  `interject = true`（daemon 要把消息插进**正在进行的** turn，`capabilities.interject = true`）→ `turn/steer { threadId, expectedTurnId, input }`。
  **插话绝不自己开 turn**：没有进行中的 turn（包括 turn 刚结束、`turn_done` 还在事件队列里没被 daemon 读到），或者 `turn/steer` 报 `no active turn to steer` /
  `expected active turn id …`，一律返回 `AdapterError::TurnEnded`，daemon 把消息退回队列、作为下一个 turn 发（以前这里会自己 `turn/start`，daemon 不知道那个 turn，
  它的事件没有 turn 包着、`turn_done` 被丢掉，会话一直显示 idle）。**已经 `cancel`、turn 还没收尾时再插话也是 `TurnEnded`，一条 `turn/steer` 都不发**（原因见下一条）。
  `interject = false` 而 adapter 里还有 turn 在跑 → `Unsupported`（daemon 不会这样发）。
  附件：图片 → `{type: "localImage", path}`（png / jpeg / gif / webp），其它类型 `Unsupported`（daemon 只把原生支持的交给 adapter，其它附件落到工作目录、路径写在文字里，ADR-44）。
- **steer 之后 interrupt，steer 的消息会丢**（真实 codex 0.157.1 实测，本地假模型服务 + 临时 `CODEX_HOME`；模型请求在途时 `turn/steer` 一条消息、紧接着 `turn/interrupt`）：
  `turn/steer` 的响应是 `{ turnId }`（接受了），`turn/interrupt` 的响应是 `{}`，turn 以 `interrupted` 收尾；但那条 steer 的消息**既没有变成 `userMessage` 条目，也没有出现在下一个 turn 请求的历史里**
  （下一个 turn 的请求里只有第一条消息、一条 `<turn_aborted>` 提示和新消息），重复两次结果一样。也就是说 steer 被接受到并入历史之间有一个窗口，interrupt 落在窗口里，消息就丢了。
  0.167.0 的对照（见下一条）：模型请求正在流式输出时，steer 之后 Codex 放弃在途的请求、带上插话重新发一次，所以这个窗口在流式阶段是毫秒级；工具执行期间窗口会不会更长，没有验证。
  反过来，interrupt 先到、steer 后到：steer 被拒绝，`-32600 no active turn to steer`（在 `turn/completed` 之后才回），已经映射成 `TurnEnded`。
  所以 `cancel` 发出之后 adapter 把插话当成「没有进行中的 turn」：`TurnEnded`、不发 `turn/steer`，daemon 把消息退回队列、作为下一个 turn 发出，不丢。
  `cancel` 之前**已经被接受**的 steer 追不回来，但 adapter 能知道它有没有被并入历史（下一条）。
- **steer 被并入历史的信号**（0.167.0 实测，同样是本地假模型服务 + 临时 `CODEX_HOME`，录制是 `real_steer_merged.jsonl`）：`turn/steer` 和 `turn/start` 的参数都有 `clientUserMessageId`；
  steer 的消息真正并入历史时，app-server 发 `item/started` + `item/completed`，条目是 `userMessage`，`clientId` 就是我们给的那个 id（`turn/start` 不带 id 的第一条消息 `clientId` 是 `null`）。
  adapter 用 `message_id` 作 `clientUserMessageId`，translator 看到主 thread 的 `userMessage` 条目带非空 `clientId` 就发 `AgentEvent::InterjectionRead { message_id }`（两条通知各一次，daemon 对重复的忽略）。
  steer 被接受后立刻 interrupt 的对照实验里没有这个条目，下一个 turn 的请求里也没有那条消息——和上一条的结论一致。
  daemon 据此区分「模型读到了」和「可能丢了」：turn 以 `cancelled` 收尾时仍未确认的插话标 `message_delivery { uncertain }`（`docs/spec/daemon.md § 7.5`）。
- **每个 `turn/start` 都带当前的覆盖项**（对「本 turn 及之后」有效）：`model`、`effort`（= thinking）、`summary`、`approvalPolicy`、`approvalsReviewer`；
  `sandboxPolicy` 和 `serviceTier` **只在与线程当前值不同时才传**（`process::Sent`）——没动过它们的会话保留用户 `config.toml` 里
  `[sandbox_workspace_write]`（网络、可写根）和 `service_tier` 的细节，因为 `sandboxPolicy` 是整个策略、不带这些细节。
- `cancel`：先把未答复的审批回 `cancel`，再 `turn/interrupt { threadId, turnId }`；3 秒内没有 `turn/completed` 就补一个 SIGINT（app-server 退出码 0，
  读任务把它记为预期内的取消退出）。取消后新来的审批直接回 `cancel`，不摆给用户。
- **`set_settings`**（传入的是完整目标设置，没给的字段 = 清除并回到默认）：model / thinking / mode / fast_mode / model_reasoning_summary 都是 per-turn 覆盖项，
  **立刻生效**（`applied_now`，下一个 turn 起），不需要重启；`system_prompt_append` 走 `thread/inject_items`（同样 `applied_now`，注入失败 = 整个调用失败，daemon 会标记重启，
  续接时再试）；只有 **`env`** 变了才 `restart_required`（环境是进程启动时定的）。校验在做任何事之前。

## 事件队列与不阻塞约定

daemon 在等 `send` / `respond_permission` / `set_settings` / `cancel` 返回期间**不读** `events()`（`AgentHandle` 文档里的不阻塞约定）。所以读 stdout 的任务**只管读、分类、处理响应和服务端请求**，
事件进一个**不限长的内部队列**，由另一个任务往有界的 `events()` 通道（1024）里送：就算 daemon 一条都不读，`turn/interrupt` / `turn/steer` / `thread/inject_items` 的响应照样能被读到、
审批请求照样能被答复。（旧实现读任务自己 `send().await` 有界通道，输出密集时通道一满就读不到 `turn/interrupt` 的响应，`cancel()` 最多卡 30 秒；Claude Code adapter 的 `set_model` /
`set_permission_mode` 回执同理，也一并改了。）`TurnDone` 的 busy 标志是在读任务里、事件入队的那一刻清的，所以 `TurnDone` 还在队列里时到达的插话得到 `TurnEnded`。
代价：消费者长期不读时队列无界增长（daemon 不会这样；一个失控的 agent 往里灌也是 daemon 的问题）。

## 超长的行

stdout 单行上限 8 MiB。真实 codex 0.157.1 上实测（本地假模型服务 + 临时 `CODEX_HOME`）：

| 消息 | 实测的最大行 |
|---|---|
| `item/commandExecution/outputDelta` | ≈ 10 KB（一个输出 23 MB 的命令是 3033 条，不累积） |
| `item/completed` commandExecution（`aggregatedOutput`） | ≈ 1 MiB（Codex 自己截断，一个 23 MB 输出的命令只有 1.09 MB） |
| 新增 11 MB 文件的补丁：`item/started` / `item/completed` fileChange | **11.3 MB**（整个文件内容在 `changes[].diff` 里） |
| 同一个补丁的 `turn/diff/updated`（整个 turn 的累计 diff，每改一次重发一次） | **11.4 MB**，发了 3 次 |

以前超过 8 MiB 就杀进程，一次大补丁就让整个 turn 以 protocol error 结束。现在：

- `turn/diff/updated`（和另外几个不用的大通知）用 `optOutNotificationMethods` 让 app-server 根本不发。
- Codex 的 stdout 行用 `JsonlChild::spawn_events`：超长的行**整行丢弃**（只记方法名和长度，`warn!`），进程不杀，以 `LineEvent::Oversize { len, prefix }`（前 4 KiB）交给读任务分类：
  - **通知**（顶层有 `method`、没有 `id`）→ 丢弃。`item/started` / `item/completed` 的补丁 / MCP 结果等，用前缀里读得到的 `type` / `id`（和第一个文件的路径、MCP 的 server / tool）补一个
    「`<标题> (details too large to show)`」的 `tool_call` 和 `[result not shown: the message was N bytes, over the 8388608-byte limit]` 的 `tool_result`，客户端的转圈停得下来，
    也不会把 turn 结束时补的「出错」安到一个其实成功了的调用头上；超长的文本 / 思考消息补 `text_done` / `thinking_done`。
  - **待答复的服务端请求**（有 `method` 和 `id`）、**对我们某个请求的响应**、**前缀里认不出是什么** → 才是协议错误：杀进程，`Exited { error: "codex protocol error: …" }`（turn 进行中先发 `agent_exited`）。
- 没有提高行上限：8 MiB 之内的行不受影响，超过的有上面的降级，不值得为一个 11 MB 的补丁让每个行缓冲区都按 64 MiB 预留。
- Claude Code adapter 仍然是「超长 = 杀进程」（它的 `tool_result` 里的整个文件内容没有别的出路）。

## 事件翻译

| app-server | anycon 事件 |
|---|---|
| `item/agentMessage/delta` / `item/completed agentMessage` | `text_delta` / `text_done`（没收到过 delta 的整段补发） |
| `item/reasoning/summaryTextDelta`、`textDelta` | `thinking_delta`（摘要第 2 段起前面补空行）；`item/completed reasoning` → `thinking_done`；没有文本的思考块发一条空 `thinking_delta` |
| `item/started` commandExecution / fileChange / mcpToolCall / webSearch / collabAgentToolCall / subAgentActivity（`kind = started`）/ imageView / dynamicToolCall / imageGeneration | `tool_call`（category：shell / file_edit / mcp / search / subagent / file_read / other；命令的 `/bin/zsh -lc '…'` 壳拆掉再显示，`input` 原样）。`subagent` 只有启动子 agent 的那次调用（`spawnAgent` / `subAgentActivity`），`wait` 等其它 collab 调用是 `other` |
| `item/commandExecution/outputDelta`、`item/fileChange/outputDelta` | `tool_output_delta` |
| `item/completed` | `tool_result`（`declined` / `failed` / 退出码非 0 → `is_error`；命令带 `exit_code`；补丁带 `unified_diff`，并为每个 change 发 `file_changed`：add → created、update → modified、delete → deleted、带 `move_path` 的 update → deleted + created） |
| `turn/plan/updated` | `plan`（`pending` / `inProgress` / `completed`） |
| `thread/tokenUsage/updated` | 累积进 `turn_done.usage`：一个 turn 里每次更新的 `last` 之和（`total` 是整个线程的累计；resume 时 app-server 会重放上一个 turn 的用量，只认当前 turn 的）。`input_tokens` **不含**缓存命中（OpenAI 的 `inputTokens` 包含 `cachedInputTokens`，这里减掉，口径与 Claude Code 一致，`input + cache_read` 不重复计数），没有费用。`context_window` = `modelContextWindow`；`context_tokens` = 最近一次 `last` 的 `inputTokens`（已含缓存命中，不再加 `cachedInputTokens`；压缩后那条更新里 `inputTokens` 是 0，取 `totalTokens`）。只认主 thread 的更新；子 agent 的 `total.totalTokens` 进它的 `task.usage.total_tokens` |
| `turn/completed` | `turn_done`：`completed` → completed，`interrupted` → cancelled，`failed` → error（先发一条 `error` 事件，除非 `error` 通知已经发过）；`usage.duration_ms` 用 `turn.durationMs` |
| `error { willRetry: false }` | `error`（`unauthorized` / 401 → `auth_failed`，限额类见下面「限额类错误」，`modelNotFound` → `model_not_found`（0.165.0 起不再重试），上下文超限 → `context_window_exceeded`，沙箱错误 → `sandbox_error`，其余 `agent_error`） |
| `account/rateLimits/updated { rateLimits { limitId, primary?, secondary? { usedPercent, resetsAt } } }` | 不发事件；按 `limitId` 记最新的窗口（稀疏更新：`null` 的窗口不清掉之前记的），只用来在 `usage_limit` 错误里补 `resets_at_ms` |
| `error { willRetry: true }`（重连中） | 可恢复的 `error`（`agent_reconnecting`），不收尾 |
| `serverRequest/resolved` | 我们答复过的请求已经不在未决表里，什么都不做；还在的（Codex 自己了结的，比如 turn 被打断）→ 删掉并发 `AgentEvent::PermissionWithdrawn`，daemon 撤下卡片 |
| `subAgentActivity` / `collabAgentToolCall` / 子 thread 的通知 | `task`（`kind = subagent`），子 agent 里的调用带 `parent_id`；子 agent 的文本 / 思考 / 计划 / 错误 / `turn/*` 不碰主 turn。见「子 agent」 |
| `warning`、`guardianWarning` | `notice { agent_notice }`（warning） |
| `configWarning`、`deprecationNotice` | `notice { config_warning }`、`notice { deprecation }`（warning；`summary` 加 `details`） |
| `mcpServer/startupStatus/updated`（`failed`） | `notice { mcp_server_failed }`（warning；`error` 原文，需要重新授权的加一句），每个 server 每个进程一次 |
| `model/rerouted` | `notice { model_fallback, model_from, model_to }`（warning），之后 `usage.model` 是新模型（子 agent 的改道只提示不改） |
| `item/autoApprovalReview/completed`（`denied` / `timedOut`） | `notice { auto_review }`（warning；被拒绝的动作 + `review.rationale`） |
| `hook/completed`（`failed` / `blocked`） | `notice { hook_failed }`（warning；`statusMessage` 或 hook 的输出） |
| `item/started` / `item/completed` contextCompaction | `activity { compacting }` / `activity { none }` + `notice { context_compacted }`（info，`message` 为空）；`activity` 只在主 turn 进行中发 |
| 其余（`thread/status/changed` / `account/*` / `thread/compacted`（已废弃，被 `contextCompaction` item 取代）/ `item/autoApprovalReview/started` / …） | 只进日志 |

**提示（`notice`）同样的文字每个进程只发一次**：`configWarning` 和 `warning` 是同一段话的两条通知，每个子 agent 的 thread 启动时又把 `warning` 发一遍（实测）。

**被打断 / 失败的 turn 不会为进行中的 item 发 `item/completed`**（实测）：`turn/completed` 时 translator 补上 `text_done` / `thinking_done` 和带 `is_error` 的 `tool_result`，客户端的转圈才停得下来。
`userMessage` item 不翻译（用户消息由 daemon 生成）。`plan` item（plan 模式的计划全文）和 `thread/name/updated` 不翻译（标题归 daemon，§ 7.7）。

## 审批与服务端请求

| 请求 | 处理 |
|---|---|
| `item/commandExecution/requestApproval` | `kind = tool`（shell）；options `allow` / `allow_session` / `deny` → `{decision: accept \| acceptForSession \| decline}`。**请求自己带的非空 `command` 为准**（标题 / `detail.command` / `input.command`），`item/started` 里记的只用来补 cwd、`commandActions` 等：zsh-exec-bridge 的子命令审批（`approvalId` 非空）同一个 `itemId` 会有多次回调，每次的 `command` 是那条子命令，用户答复的也是那条；这种标题是 `Run sub-command` |
| `item/fileChange/requestApproval` | `kind = tool`（file_edit）；补丁内容在同一个 item 的 `item/started.changes` 里（请求本身只有 `itemId`、`reason`、`grantRoot`），标题 / 路径 / diff 从那里补；答复同上。显示规则见下 |
| `item/permissions/requestApproval` | `kind = tool`（other，tool = `requestPermissions`）；allow → `{permissions: <请求原样>, scope: "turn"}`，allow_session → `scope: "session"`，deny → `{permissions: {}}` |
| `item/tool/requestUserInput` | `kind = question`；选项 id = label（答复里要回 label），`isOther` / 没有选项 → `free_text`；答 `{answers: {<题 id>: {answers: [...]}}}`；跳过 → `{answers: {}}` |
| `mcpServer/elicitation/request`，`_meta.codex_approval_kind = "mcp_tool_call"` | MCP 工具调用的审批：`kind = tool`（mcp），标题 `Run MCP tool <server>/<tool>`，`input` = `_meta.tool_params`，`detail.description` = `_meta.tool_description`。options：`allow` → `{action: accept}`；`_meta.persist` 含 `session` 才有 `allow_session` → `{action: accept, _meta: {persist: "session"}}`；含 `always` 才有 `allow_always` → `… persist: "always"`；`deny` / 超时 / 取消 → `{action: decline}` |
| `mcpServer/elicitation/request`，`mode = form` | `kind = question`，schema 的每个属性一题（顺序是 app-server 给的字母序）：enum / `oneOf` / `anyOf` → choices（`enumNames` / `title` 做标签），数组 → 多选，boolean → choices `true` / `false`（Yes / No），string / number / integer → `free_text`（数值题的文字里写范围）；`required` 里没有的属性 `Question.optional = true`（必答是默认，题干里不另外标）；说明（`message`）进标题（多行 / 太长的并进第一题）。options `accept`（Submit）/ `decline`。答 `accept` + `answers` → `{action: accept, content: {…}}`，按 schema 类型转换（整数 / 小数 / 布尔 / 数组），没答的非必填项省略；必填缺失、类型不对、不在候选里、超出 `minimum` / `maximum` → 按 `decline` 答复，并发一条可恢复的 `error { elicitation_invalid_answer }` 说明哪一项；`decline`、超时、会话取消 → `{action: decline}`。没有属性的表单（别的确认）→ `kind = other`，只有接受 / 拒绝 |
| `mcpServer/elicitation/request`，`mode = url` | `kind = other`，`detail.text` = `message`，`detail.url` = `url`（只接受 `http` / `https` 且不含空白 / 控制字符，否则按 `decline` 答复并发 `error { elicitation_rejected }`）。options `accept`（I've completed it）→ `{action: accept}`、`decline` |

- 审批请求带的 **`reason` 放在 `detail.tool.detail.description` 的最前面**（web 的审批卡片在命令下面显示这一段），同时保留在 `detail.tool.input.reason`。
- **补丁审批的显示规则**（现在需要审批的往往恰好是写项目外的补丁，显示不能误导）：
  - cwd 里面的路径写相对路径，**cwd 之外的保持绝对路径**（标题、`detail.path`、diff 头一致；`/etc/hosts` 不会再被显示成 `etc/hosts`；含 `..` 的也算项目外）。diff 头：里面 `a/<相对>` / `b/<相对>`，项目外直接是绝对路径。
  - 多文件补丁：标题写清文件数和前 3 个名字（`Edit 3 files (src/a.rs, /home/me/.ssh/authorized_keys, new.txt)`，CLI 通知只显示标题）；`detail.description` 依次是 `reason`、全部路径清单（`- edit …` / `- create …` / `- delete …` / `- move … to …`）、`grantRoot` 的说明；
    全部路径也在 `input.changes[].path` 里；`detail.path` 仍是第一个。
  - `grantRoot` 非空（同时要求本会话写这个根目录）：标题加 `and allow writing under <root> for this session`，说明里加一句 `This also grants write access under <root> for the rest of the session.`。
  - 拿不到 `item/started`（先到的是请求）：标题 `Edit files (patch contents unknown)`，说明以 `The patch contents are unknown: …` 开头，`input.contentUnknown = true`；请求里有的（`reason`、`grantRoot`）照常显示。
- **会话取消时**未答复的审批回 **`cancel`**（`decline` 会让 agent 接着干，`cancel` 同时中断 turn）。实测 `acceptForSession` 即使不在请求的 `availableDecisions` 里也被接受；
  `decline` 之后 agent 继续同一个 turn。
- 子 agent 里的请求（`threadId` 不是主 thread）和主 agent 的走同一条路，标题后加 `(sub-agent <名字>)`，让用户看得出是谁在问。
- 不能交给用户的 elicitation（`openai/form`、`openaiForm` 模式——`requestedSchema` 不限形状，我们不知道它的语义；读不懂的 schema；超过 50 个属性；URL 不是 http(s)）按 `{action: decline}` 答复，并发一条可见的可恢复 `error { code: elicitation_rejected }`（和 Claude Code adapter 同一个 code）。
  MCP server 给的文字 / 候选有长度上限（单段 2000 字节、单个枚举 100 项），免得它撑爆请求。
- **v0.1 不支持的服务端请求按 schema 回拒绝，并发一条可见的 `error { code: unsupported_request }`**（不能挂着不回，否则 turn 卡死）：
  `item/tool/call`（动态工具，我们不注册）→ `{success: false, contentItems: [...]}`；
  旧版 `applyPatchApproval` / `execCommandApproval` → `{decision: "abort"}`；`account/chatgptAuthTokens/refresh`（我们不管 token）和 `attestation/generate` → JSON-RPC 错误 `-32603`；
  任何不认识的方法 → `-32601`。参数形状不对的审批请求 → `-32602`。

## 限额类错误

`codexErrorInfo`（schema 里 `CodexErrorInfo`，`codex-cli 0.172.0` 的稳定版 schema 核对过取值）按用户该做的事分开：

| 码 | `recoverable` | 上游信号 | `resets_at_ms` |
|---|---|---|---|
| `usage_limit` | true | `usageLimitExceeded`（账号用量 / 额度耗尽；唯一的真实录制消息是 "Quota exceeded. Check your plan and billing details."，也就是它还包括 API key 的计费额度用完，那种情况不会自己恢复，所以文案不承诺“等恢复”）；`apiKeySpendLimitExceeded` / `projectSpendLimitExceeded` / `organizationSpendLimitExceeded`（0.172.0 拆出来的 API key / 项目 / 组织花费上限）；`gatewaySpendLimitExceeded`（0.179.0 的 schema 里新增，网关的花费上限，没有实录） | `account/rateLimits/updated` 里已满（`usedPercent ≥ 100`）、`resetsAt`（Unix 秒）还在未来的窗口，**按计量桶选**，见下。没有可信的就不带，不估算。花费上限不按用量窗口恢复，一律不带 |
| `rate_limited` | true | `rateLimitExceeded`；HTTP 429（`httpStatusCode` 或消息里的 `429 too many requests`） | 不带 |
| `overloaded` | true | `serverOverloaded`；`policyCapacityUnavailable`（0.166.0，按策略分到的容量暂时没有——schema 没有写明含义，按名字当作上游暂时没有容量，稍后再试）；`flexUnavailable`（二进制里的文案 "Flex capacity unavailable."） | 不带 |
| `budget_exceeded` | true | `sessionBudgetExceeded`：会话共享的 token 预算（`token_budget` 功能，二进制里的提示是 "weighted tokens left in the shared session token budget"）用完了，要改 Codex 自己的配置（anycon 没有这个设置项，Codex 也拒收 `max_budget_usd`）。不是套餐限额，所以不和 `usage_limit` 合并；`turn_done.reason` 仍是 `error`（改成 `budget` 会让 daemon 把会话标成已结束） | 不带 |

**恢复时间按计量桶选**：Codex 有按模型的限额（文案 "You've hit your usage limit for <model>…"，`RateLimitSnapshot` 有 `limitName` / `normalModelSlug`），不同桶的恢复时间不能混在一起。adapter 按 `limitId` 记每个桶最新的窗口（稀疏更新：`null` 的窗口不清掉之前记的），然后：

1. 已满的桶里有 `normalModelSlug` 等于当前会话模型（不分大小写）的 → 用它；
2. 否则只有**一个**桶已满 → 用它；
3. 仍有歧义（多个桶都满了、又认不出哪个是当前模型的）→ 不带，不猜。

“得全部恢复才能接着用，取最晚的”只在**同一个桶内**成立（`primary` / `secondary` 都满了）。已经过去的 `resetsAt` 是过期的记录，不用（时钟可注入，`Translator::with_clock`）。

**已知限制**：会话的进程不读 `account/rateLimits/read` 的基线，只靠 `account/rateLimits/updated` 的推送（读账号用量的 `usage.rs` 另起进程，结果不给会话的进程）。新进程的第一个 turn 就撞限额时可能还没收到过用量通知，这时拿不到恢复时间（错误本身照常报 `usage_limit`）。`usage_limit` 的真实录制 `real_error_usage_limit.jsonl` 里没有用量通知，但那份录制是在通知被 opt-out 的状态下做的，所以它说明不了 Codex 在限额时会不会推这条通知；窗口、桶和 `resetsAt` 的形状只按 schema 写。

不带 `limit_scope`：`limitName` / `normalModelSlug` 暗示有模型专属的计量桶，但错误本身没有说是哪一个，不够可靠。

测试：`codex_translate.rs` 的 `errors_become_coded_error_events` 和 `limit_errors_are_told_apart`；`translate.rs` 单元测试 `error_codes`、`usage_limit_error_carries_the_reset_time_the_account_reported`（合并稀疏更新、同桶取最晚、忽略过期的恢复时间）、`the_reset_time_comes_from_the_bucket_of_the_current_model`（桶的选择和歧义）。下面的 fixture 是在 `real_error_usage_limit.jsonl` 的基础上手写的（只换了 `codexErrorInfo` 和 `message`，用量通知按 schema 写）：`error_usage_limit_resets.jsonl`（一个桶的两个窗口都满了）、`error_rate_limit_exceeded.jsonl`、`error_server_overloaded.jsonl`、`error_policy_capacity.jsonl`、`error_flex_unavailable.jsonl`、`error_session_budget.jsonl`；测试回放用固定在 2026-10-01 的时钟。

## 子 agent、MCP elicitation、压缩上下文（`codex-cli 0.164.0` 实测，2026-10-26）

办法：用和 adapter 一样的 `initialize` 参数（`experimentalApi: false`、同一份 `optOutNotificationMethods`）驱动真 `codex app-server`，逐行记下两个方向的全部消息；
临时 `CODEX_HOME`（`config.toml` 的副本，不碰 `~/.codex`），reasoning effort 调到 low，一共 9 次很短的真实模型调用（子 agent 3 次、MCP 4 次、压缩 1 次、再加一次经过 adapter 的端到端）。
MCP 用一个只靠标准库的 stdio MCP server（一个工具在 `tools/call` 里回头发 `elicitation/create` 的表单 / URL 模式，一个 `readOnlyHint: false` 的工具）。
入库的 fixture 清洗过（`real_subagent_*`、`real_mcp_*`、`real_context_compaction`、`real_startup_notices`）。

**子 agent**

- 启用：`features.multi_agent` 在 0.164.0 是 stable 且默认开（`codex features list`），不用配置；`multi_agent_v2`（stable、默认关）打开后事件形状一样。
- **子 agent 的通知走同一条连接**，各带自己的 `threadId`：`thread/status/changed`、`turn/started`、`item/*`（含 `agentMessage`、`reasoning`、`commandExecution`）、`item/*/delta`、
  `thread/tokenUsage/updated`、`warning`、`turn/completed`。子 thread 的 `turn/started` / `turn/completed` 里 `turn.rootTurnId` 是**主 turn** 的 id（主 turn 的是它自己）。没有子 thread 的 `thread/started`。
  子 agent 的审批请求（`item/commandExecution/requestApproval` 等）也走这条连接，`threadId` 是子 thread、`itemId` 是子 thread 里的 item（item id 全局唯一，所以主 thread 的 `tools` 表照样查得到）。
- **启动子 agent 不是 `collabAgentToolCall`**，而是主 thread 里的 `subAgentActivity { kind: "started", id: <模型那次调用的 id>, agentThreadId, agentPath: "/root/<名字>", model, reasoningEffort }`
  （`item/started` 和 `item/completed` 同一毫秒，在子 thread 的 `turn/started` 之前）。结束时又一个 `subAgentActivity { kind: "completed", id: "subagent-completed-<子 turn id>" }`，紧挨着子 thread 的 `turn/completed`
  （schema 里 `kind` 还有 `interacted`、`interrupted`，没有触发）。主 agent 等子 agent 用 `collabAgentToolCall { tool: "wait", receiverThreadIds: [], agentsStates: {} }`——
  **完成时 `receiverThreadIds` 和 `agentsStates` 也是空的**，子 agent 的结果不在这里。`spawnAgent` 带 `receiverThreadIds` / `agentsStates` 的形状（其它版本 / 工具）只按 schema 手写进 `subagent_collab.jsonl`。
- 旧代码的后果：子 agent 的 `turn/completed` 之所以没结束主 turn，只是因为 turn id 对不上；它的文本、思考、计划会混进主流，工具调用没有 `parent_id`，`subAgentActivity` 被丢弃。
- **现在的处理**（`translate.rs`）：
  - 主 thread 的 id 由 `handle` 在握手后告诉翻译器（回放时从第一个我们自己的 turn 的 `turn/started` 学）。其它 thread 的通知**绝不**碰主 turn：不结束它、不进它的用量 / 计划 / 错误、文本和思考不进主流（和 Claude Code 一致：子 agent 的文本不进主流）。
  - **只有被明确宣布为子 agent 的 thread 才会露面**。从 `subAgentActivity`、`collabAgentToolCall` 的 `receiverThreadIds`（`spawnAgent`）和 `agentsStates` 的键登记子 agent 时，始终排除主 thread。Codex 0.180.0 中子 agent 向主 agent 汇报时，`subAgentActivity { kind: "interacted", agentPath: "/root" }` 的 `agentThreadId` 是接收消息的主 thread。别的 thread（比如自动审批的审查 thread，它有自己的 `item/autoApprovalReview/*`）发来的通知一律忽略。
  - `subAgentActivity(started)` → `tool_call`（`spawnAgent`，category `subagent`，`parent_id` 为空；嵌套时指向上一层）+ `task`（`id` = 子 thread id，`tool_id` = 这次调用的 id，`title` = `agentPath` 去掉 `/root/`）；`item/completed` → `tool_result`（`Started sub-agent <名字> (<模型>)`）。
    `collabAgentToolCall(spawnAgent)` 的接收方登记为子 agent，`tool_id` 是这次调用，名字取 prompt 的第一行；`tool_result` 的 `output` 是每个子 agent 一段「名字: 状态」加它的消息，不再是 `agentsStates` 的原始 JSON。
  - 子 agent 里的工具调用 → `tool_call` / `tool_result`，`parent_id` = 启动它的那次调用。**只在主 turn 进行中展示**（turn 之外发出去的 `tool_call` 没有地方收尾）；子 agent 的 turn 结束时它没完成的调用补一条出错的 `tool_result`。
  - `task` 快照（整条取代前一条，没变不重发）：`status` 由 `subAgentActivity` 的 `started` / `interacted`（running）、`completed`、`interrupted`（cancelled）、子 thread 的 `turn/started` / `turn/completed`（`completed` / `interrupted` / `failed`）、
    `agentsStates` 的状态（`pendingInit` / `running` → running，`completed`，`errored` → failed，`interrupted` / `shutdown` / `notFound` → cancelled）和 `thread/closed` 决定；`usage` = 子 thread 累计的 `totalTokens`、工具调用数、最近一个 turn 的耗时；
    `last_tool` = 最近一次调用的名字；`summary` = 它最近一条完整的回复（失败时是错误信息），最多 4 KiB。一个已经 completed 的子 agent 收到 `interacted` 或开始新 turn 会重新变成 running（task 是对子 agent 当前状态的快照，不是一次性的）。
  - 子 agent 在主 turn 结束之后还在跑（后台）：`task` 照常更新，进程退出时 daemon 把没收尾的补成 cancelled。**`AgentEvent::Background { tasks }` = 还在跑（`task` 快照是 `running`）的子 agent 数**，每次通知处理完对一次数、变化就发（含降到 0）：不发的话 daemon 会在 `idle_timeout` 到期时回收进程，把还在干活的子 agent 一起杀掉（回收的条件见 `docs/spec/daemon.md § 7.3`）。降回 0 靠：子 thread 的 `turn/completed`（任何状态）、`subAgentActivity` 的 `completed` / `interrupted`、`agentsStates` 里的终态、`thread/closed`；另外用户取消主 turn（`turn/completed { interrupted }`）时，还在跑的子 agent 一并标成 cancelled（实录里没有观察到「主 turn 被打断时子 agent 一定会收到收尾通知」——`subagent_collab` 里被打断的子 agent 有，是按 schema 手写的——所以不依赖它；子 agent 其实还在跑的话，它之后自己的通知会把状态改回来）。主 turn 失败 / 正常结束时不动子 agent。Codex 的父 agent 不会被子 agent 的完成唤醒，所以不会有 `TurnStarted`；daemon 靠 `turn_finished` 的兜底补发通知。

**MCP elicitation 和 MCP 工具审批**

- **MCP 工具调用的审批走 `mcpServer/elicitation/request`，不是 `item/tool/requestUserInput`**。`readOnlyHint: true` 的工具不问，`readOnlyHint: false` 的在 `on-request` 下问（没标 `readOnlyHint` 的没有实测）。请求：
  `{ threadId, turnId, serverName, mode: "form", message: "Allow the demo MCP server to run tool \"wipe_cache\"?", requestedSchema: {type: "object", properties: {}},
  _meta: { codex_approval_kind: "mcp_tool_call", persist: ["session", "always"], tool_description, tool_params: {…}, tool_params_display: [{name, value, display_name}] } }`。
  请求里**没有 item id 也没有工具名**（工具名在 `message` 里）；adapter 先找参数一致的、正在进行的 `mcpToolCall` 取工具名，找不到再从 `message` 里的 `tool "…"` 取。
  答复 `{action: "accept"}` 放行；`{action: "accept", _meta: {persist: "session"}}` 放行并且**同一个 turn 里第二次调用不再问**（实测）；`persist: "always"` 是「以后都允许」，没有实测；
  `{action: "decline"}` → 该调用 `failed`，`error.message = "user rejected MCP tool call"`；`{action: "cancel"}` → `"user cancelled MCP tool call"`；两种之后 agent 都照常继续同一个 turn。
  adapter 取消时也回 `decline`（随后还有 `turn/interrupt`）。
- **MCP server 自己的 elicitation**：Codex 作为 MCP 客户端在 `initialize` 里声明 `capabilities.elicitation: { form: {}, url: {} }`。server 发 `elicitation/create` 时，app-server 转成同名的 `mcpServer/elicitation/request`：
  `mode: "form"`（`message` + `requestedSchema`，`_meta` 为 null；**属性顺序是字母序**，app-server 不保留 server 给的顺序）或 `mode: "url"`（`message`、`url`、`elicitationId`）。
  答复 `{action: "accept", content: {…}}`（表单）/ `{action: "accept"}`（URL）原样转给 server（server 收到的 `content` 就是我们发的；URL 模式 server 收到 `content: {}`）。schema 里还有 `openai/form`、`openaiForm` 两种 `mode`，没见到。
- 每个请求紧跟一条 `serverRequest/resolved`；请求发出时对应的 `mcpToolCall` item 已经 `inProgress`，答复后才完成。

**压缩上下文**

- `thread/compact/start { threadId }`（响应 `{}`）会开一个**自己的 turn**：`turn/started` → `item/started { type: "contextCompaction", id }` → 几条 `thread/tokenUsage/updated` → `item/completed { contextCompaction }` → `turn/completed`
  （turn 里没有别的 item）。自动压缩发生在我们自己的 turn 里时，同样的两个 item 出现在那个 turn 中间，翻译成 `activity { compacting }` → `activity { none }` + `notice { context_compacted }`。
  已废弃的 `thread/compacted` 通知在这次实测里没有出现。
- 用量口径：`last.totalTokens = inputTokens + outputTokens`，`inputTokens` **已含** `cachedInputTokens`（18150 输入里 3712 缓存命中）。压缩后的那条更新是 `last = { totalTokens: 5985, inputTokens: 0, … }`——
  压缩后的上下文估计只在 `totalTokens` 里，所以 `context_tokens` 取 `inputTokens`，为 0 时取 `totalTokens`。压缩 turn 开头还重复了一次上一个 turn 的 `last`（只在用户触发的压缩里见到，会多算进那个 turn 的累计；自动压缩没有实测）。
- `modelContextWindow` 随每条 `thread/tokenUsage/updated` 给出（实测 258400）。

**启动时的提示**：`configWarning`（没有 `threadId`）在 `initialize` 之后马上到，`warning` 把同一段话在 `thread/start` 之后再发一遍（带 `threadId`），每个子 agent 的 thread 又各发一遍；
`mcpServer/startupStatus/updated` 按 server 报 `starting` → `ready` / `failed`（`error` 是原因，如 `MCP client for \`broken\` failed to start: MCP startup failed: No such file or directory (os error 2)`），同一个 server 的失败只提示一次，子 agent 的 thread 要是再报一遍也不重复。

## 0.165 / 0.166 的变化（`codex-cli 0.166.0` 实测，2026-11-02）

- **提供方校验**：0.166 / 0.167 上换默认提供方会让 `turn/start` 和 `thread/resume` 报 `modelProviderMismatch`；0.168.0 起不再报，见「0.168–0.172 的变化」。
- **thread 卸载**：`thread_unload_delay_secs` 默认值从 1800 降到 60（没有订阅者、也没有活动的 thread 才卸载）。adapter 一直连着、只开一个 thread，不受影响：
  空闲 75 秒（默认值）、以及设成 0 后空闲 5 秒，下一个 turn 都正常收到 `turn/completed`。`real_a_turn_after_an_idle_pause_still_completes_with_immediate_unloading` 用 0 固定下来。
- **会话中途改 reasoning effort** 默认开启（`reasoning_effort_override` 转正）：每个 `turn/start` 带的 `effort` 照常生效，实测模型请求里的 `reasoning.effort` 第一个 turn `low`、第二个 turn `high`。
- **大补丁**：处理 11 MB 补丁时，用户消息之后约 25 秒才有补丁的 `item/started`，中间没有任何通知（0.164.0 上同一个用例按每个事件 15 秒的等待通过了，所以那时的空档短于 15 秒）。adapter 不受影响，`real_custom_provider_is_ready_and_survives_a_huge_patch` 相邻事件之间改成最多等 90 秒。
- **线上格式的新字段**：thread item 上的 `startedAtMs` / `completedAtMs`、通知顶层的 `emittedAtMs`、`Account` 的 `gcp` 类型和 `workspaceName`、`ThreadUsage.nativeUsageUsdMicros`（只在 `account/tokenUsage/read` 的响应里），adapter 都不读；`AccountRef.kind` 是字符串，`gcp` 照常解析。
- **续接 / 分叉时保留已批准的权限设置**（#57227）：按更新日志，`acceptForSession` 一类的会话级批准在 `thread/resume` 之后可能仍然有效（daemon 空闲回收再续接也算）；**没有实测**，所以「和 Claude Code adapter 的行为差异」里没有写成事实。
- npm 包装器改成 `execve` 原生二进制、standalone 包多了 `codex-exec-server`：进程组照常整个清掉，没有要改的。

## 0.168–0.172 的变化（`codex-cli 0.172.0` 实测，2026-12-01）

- **提供方跟着 thread 走**（0.168.0，#59503）：`real_a_thread_keeps_its_provider_and_a_removed_provider_is_an_agent_config_error` 固定了四步——换默认提供方（新的那个指向没人监听的端口）之后
  同进程的 turn 和冷续接都还发给 thread 原来的提供方；删掉它的定义后续接报 `AgentConfig`、不退回 `thread/start`；加回来能接着同一个 thread。`handle.rs` 按 `data.type` 的 `modelProvider` 前缀识别，不用改。
  对用户的影响：在 `config.toml` 里换了提供方，**已有的会话不会跟着换**，只有新会话用新的提供方。
- **新的错误码**（稳定版 schema 的 `CodexErrorInfo`，tag 0.167.0 和 0.172.0 逐项对比）：`apiKeySpendLimitExceeded` / `projectSpendLimitExceeded` / `organizationSpendLimitExceeded`（0.172.0，#62329，
  从 `usageLimitExceeded` 拆出来的花费上限）、`bioPolicy`（0.171.0）。`inferenceHookDenied`（0.169.0）在 schema 里是单独的一个 `anyOf` 分支。映射见「限额类错误」和 `translate.rs` 的 `error_code`。
- **握手时的 `configWarning`**：用户配置里有废弃的键（比如 `disable_response_storage`）时，0.172.0 在握手期间发一条 `configWarning`，转成的 `notice` 排在 `Started` 前面。daemon 不依赖这个顺序；
  `real_logged_in_turn` 等 `Started` 时跳过 notice。
- 稳定版接口其余没有影响 adapter 的变化：服务端请求和 `ThreadItem` 类型没有新增，`turn/start`、`thread/start`、`thread/resume` 的参数和响应不变，新通知只有 `thread/search/partial`（丢弃）。
  `collaborationMode`、`permissions`、`thread/settings/update` 仍然只在 experimental schema 里，`plan_mode` 继续不提供。

## 和 Claude Code adapter 的行为差异

- 一个进程的 **thread id 由 Codex 分配**（Claude Code 的 session id 是我们生成的），`Started` 要等握手完成；`spawn` 因此是异步握手，失败在 `spawn` 里报。
- **`interject = true`**：daemon 带 `interject` 发来的消息是 `turn/steer`，不是排队；turn 已经结束、或者已经 `cancel` 而还没收尾，则 `TurnEnded`。Claude Code 是写进 stdin 的用户消息，并不进这一轮时由 CLI 单独再跑一轮（见它的 README「插话」）。
- **设置几乎都能热改**（Claude Code 的思考等级要重启进程）；只有 `env` 要重启。
- `system_prompt_append` 的后续改动走 `thread/inject_items`（追加，不是替换；见上）。
- 取消用 `turn/interrupt`，兜底 SIGINT；审批回 `cancel`。
- 用量没有费用，且 `input_tokens` 已扣除缓存命中。
- 权限模式不同（四档）；没有 `plan` 权限请求、`max_turns`、`max_budget_usd`。
- 重连中的错误是 `agent_reconnecting`（可恢复），Claude Code 没有等价物。

## 测试

- `tests/bin/fake-codex`（Python）：`--version`、`login status`（`FAKE_CODEX_AUTH=in|apikey|out|error|hang`）、`app-server`（回放 fixture，服务端请求要等客户端答复，`turn/steer` / `turn/interrupt` /
  `thread/inject_items` / `thread/resume` / `account/read` 的行为和真的一致（被接受的 `turn/steer` 立刻回一对 `userMessage` 条目，带着 `clientUserMessageId` 作 `clientId`；`FAKE_CODEX_STEER_NO_ECHO=1` 模拟被丢掉的 steer），日志记录收到的每条请求；`FAKE_CODEX_*` 开关见脚本头；fixture 里的 `{"_hold": true}` 让 turn 一直开着等客户端打断）。
- `tests/codex_probe.rs`、`tests/codex_process.rs`、`tests/codex_translate.rs`：探测（含 `account/read` 判定、cheap 探测沿用、`account/read` 失败时沿用上一次权威判定）、进程级（握手、参数、审批、取消 / 转向 / 插话、不阻塞、超长行、设置、续接与 `agent_context_reset`、崩溃、关闭）、翻译。
  不阻塞用例：fake 连续输出 5000 条 delta 且不读 `events()` 时，`cancel()` / 插话 / `set_settings` 都要在 5 秒内返回，随后读到全部 5000 条和 `turn_done { cancelled }`。
- `fake-codex` 的 fixture 里，带 `"_nowait": true` 的服务端请求发出去不等答复（后面跟一条 `serverRequest/resolved` = Codex 自己了结了它）：`exec_approval_resolved_by_codex.jsonl`（由 `real_exec_approval` 改出来）
  和 `codex_process.rs::an_approval_codex_resolves_on_its_own_is_withdrawn`。
- `tests/fixtures/codex/`：`real_*.jsonl`、`initialize_response.json`、`model_list.json`、`config_read_*.json`、`thread_*_response.json`、`account_read_{out,custom,apikey}.json` 是用**本机真实的 `codex app-server` 0.157.1**
  录的——模型输出是脚本（本机的 OpenAI 登录不可用），办法是在临时 `CODEX_HOME` 的 `config.toml` 里配一个自定义提供方
  （`wire_api = "responses"`、`base_url = http://127.0.0.1:<port>/v1`），再起一个本地小服务（现在是 `tests/bin/fake-responses`）按 Responses API 的 SSE 格式回放脚本；
  所以协议层（通知顺序、审批请求的形状、`turn/completed` 的各种状态、`serverRequest/resolved`）是真的。录制入库前清洗：路径 → `/work/proj`、`/home/user/.codex`，
  thread / turn id → `FIXTURE_THREAD` / `FIXTURE_TURN`，去掉主机名 / 安装 id（`recordings_carry_no_local_environment` 兜底）。
  `real_subagent_spawn`、`real_subagent_command`、`real_mcp_elicitation`、`real_mcp_tool_declined`、`real_context_compaction`、`real_startup_notices` 是 **`codex-cli 0.164.0` 的真实录制**
  （这几个的模型输出也是真模型的一次很短的调用，不是脚本；模型名 → `fixture-model*`，子 thread / turn → `FIXTURE_CHILD` / `FIXTURE_CHILD_TURN`，item id → `call_1` / `exec_1` / `msg_1`…）。
  `real_steer_merged` 是 **`codex-cli 0.167.0` 的真实录制**（同上，本地假模型服务；一个 turn 里 `turn/steer` 一条带 `clientUserMessageId` 的消息，回放的是通知，不含请求的响应）。
  其余（`tools_and_plan`、`command_failed`、`reconnecting`、`unsupported_requests`、`long_text`、`two_turns`、`account_read_chatgpt`、`subagent_collab`（`collabAgentToolCall` 的 `spawnAgent` / `wait`、被打断的子 agent）、
  `notices`（每种提示各一条，含重复的）、`mcp_elicitation_forms`（各种类型的表单、非法 URL、`openai/form`、只有 `session` 持久化的审批、空表单））按 schema 手写，`unknown_things` 故意带着不认识的东西。
- `tests/real_codex.rs`（`#[ignore]` + `ANYCON_REAL_AGENT_TESTS=1`）：
  - `real_schema_validates_every_fixture` / `real_schema_validates_what_the_adapter_sends`：用本机 `codex app-server generate-json-schema`（稳定版，**不入库**）校验全部 fixture
    （服务端通知 / 请求、各种响应，含 `account/read`）以及 adapter 对着假 app-server 实际发出的每一条请求、通知和对服务端请求的答复；后者覆盖四档权限模式，包括 `auto_review`
    （线程一开始就是 `auto_review`，和中途切到 `auto_review`）。**不需要登录**，不联网。
  - `real_app_server_handshake`：对真 app-server 跑探测（空 `CODEX_HOME` → `account/read` 说要登录 → `not_authenticated` + 完整模型列表）、`thread/start`、`thread/inject_items`、`thread/resume` 的 "no rollout" 回退
    （连同 `agent_context_reset` 提示）。不碰 `~/.codex`。
  - `real_custom_provider_is_ready_and_survives_a_huge_patch` / `real_cancel_under_heavy_command_output_returns_promptly`：真 app-server + `tests/bin/fake-responses` + 临时 `CODEX_HOME`（**不走用户配置的提供方**，不联网）：
    自定义提供方 `login status` 说未登录、`account/read` 说不需要 → ready，cheap 探测沿用；11 MB 的补丁（真实 codex 会产生 11 MB 的 `item/started` / `item/completed`）不弄死会话；
    命令输出很密（`yes`）时 `cancel()` 毫秒级返回、随后读到 `turn_done { cancelled }`。
  - `real_a_steered_message_is_reported_as_read_when_it_is_merged`：模型请求在途时 `turn/steer`，turn 正常走完，收到 `InterjectionRead { message_id }`，那条消息也出现在随后的模型请求里；
    `real_a_steered_message_is_lost_when_the_turn_is_then_interrupted` 里被丢掉的 steer 则没有（固定「并入历史才有 `userMessage` 条目」这个信号，codex 改了行为它们会失败）；
  - `real_a_steered_message_is_lost_when_the_turn_is_then_interrupted`：模型请求在途时 `turn/steer` 一条消息、再 `cancel`，下一个 turn 的请求历史里没有那条消息（把「会丢」固定下来，codex 改了行为它会失败）；
    假服务（`tests/bin/fake-responses`）可以把收到的每个模型请求写进日志文件。
  - `real_a_thread_keeps_its_provider_and_a_removed_provider_is_an_agent_config_error`：见「0.168–0.172 的变化」；`real_a_turn_after_an_idle_pause_still_completes_with_immediate_unloading`：见「0.165 / 0.166 的变化」
    （`StubHome` 的 `config.toml` 里默认有 `fake` / `fake2` 两个提供方，`configure` 可以换选中的那个、加顶层设置，`configure_providers` 可以只定义其中一部分、让某个指向没人监听的端口）。
  - `real_logged_in_turn`：真的 `pong` 一轮，**会通过用户配置的提供方发一个真实请求**；没登录（`login status` 说未登录、`account/read` 又说要登录）就跳过；留在用户 `~/.codex` 里的 thread 事后归档（可逆）。
    需要时用 `--skip real_logged_in_turn` 跳过。

```text
ANYCON_REAL_AGENT_TESTS=1 cargo test -p anycon-adapters --test real_codex -- --ignored --nocapture --skip real_logged_in_turn
```

## 已知限制

- `plan_mode` 没有（experimental，见上）。`auto_review` 模式下 Codex 的审查：被拒绝 / 超时的是 `notice { auto_review }`，放行的不单独展示（`item/autoApprovalReview/started` 只进日志）。
- `thread/resume` 回退到新 thread 时，如果旧 rollout 其实被删了，上下文会丢（daemon 的事件历史还在）。
- `system_prompt_append` 的后续改动是「追加一条新指令」，旧指令仍留在历史里。
- 不支持动态工具、ChatGPT token 刷新、`openai/form` 模式的 elicitation（都会被拒绝并提示）。
- 超长（> 8 MiB）的通知不看 `threadId`：子 agent 的超长 `item/*` 会被当成主 thread 的补一个「内容没显示」的调用（前缀 4 KiB 里读不到 `threadId`）。
- 子 agent 的 `subAgentActivity` / `collabAgentToolCall` 在子 thread 的第一条通知之后才到的话（`collabAgentToolCall(spawnAgent)` 完成时才带 `receiverThreadIds`），那之前的子 thread 通知被当成"没宣布的 thread"忽略。
  实测 `subAgentActivity` 总在子 thread 的 `turn/started` 之前到，`collabAgentToolCall(spawnAgent)` 的时序没有实测。
- 单个 app-server 进程服务多个会话（共用进程）留到确有需要时再做，那是 adapter 内部的事，不影响协议（ADR-26）。
- **cacheWrite 口径待确认**：`thread/tokenUsage/updated` 里的 `cacheWriteInputTokens` 和 `inputTokens` 是什么关系还不知道。现在 `input_tokens = inputTokens - cachedInputTokens`，`cache_write_tokens = cacheWriteInputTokens`（大于 0 才给）；
  如果 `inputTokens` 本身就包含 cache write，那 `input_tokens` 里还含着 cache write，和 `cache_write_tokens` 重复计数。本机见到的所有真实输出里 `cacheWriteInputTokens` 都是 0，确认不了。
  要确认需要：一个会报 cache write 的提供方（Bedrock / Anthropic 一类）的真实 `thread/tokenUsage/updated`，且 `cacheWriteInputTokens` 非零，最好再带上同一个请求的提供方侧计费用量（输入 / 缓存读 / 缓存写各多少 token）对照，看 `inputTokens` 等于哪几项之和。
- 事件的内部队列无界（不阻塞约定的代价，见上）。
- 超长（> 8 MiB）的 `item/*` 通知只留「内容没显示」的调用 / 结果；补丁的 `file_changed` 事件和 diff 在这种情况下没有。
- `login status` 没变而 `config.toml` 改了提供方时，cheap 探测不会发现（见「认证判定」），要等完整探测。
- 一条已经被 `turn/steer` 接受、但模型还没读到的插话，如果随后用户 `cancel`，会被 codex 连同 turn 一起丢掉（上面「steer 之后 interrupt」）。codex 不会把它找回来，adapter 也不重发（可能已经并入了历史）；
  adapter 发 `InterjectionRead` 说明哪些读到了，daemon 把收尾时已派发但尚未确认的插话标成 `message_delivery { uncertain }`，由用户决定要不要重发。只有 `cancel` 之后才到的插话会被退回队列、作为下一个 turn 发出。
  `userMessage` 通知和 `turn/completed` 在同一个有序通道里、由 daemon 的 driver 逐条处理，确认一定先于 `turn_done` 被处理，所以不会因为通知还没处理而误标。
  进程崩溃或 turn 以 `error` 收尾时，daemon 给仍待确认的插话补标。daemon 启动恢复时也会补标未确认的消息。确认通知丢失时（例如超过 8 MiB 的 `userMessage` 被丢弃），已读消息也可能被标记。
- 完整探测里 `account/read` 失败、而 `login status` 没变时，沿用的是同一个二进制上一次的权威判定：如果 `config.toml` 在这期间改了提供方而 `account/read` 又一直失败，要等它恢复才会更新（`login status` 看不出提供方）。

## 分叉

- 首次发送走 `thread/fork { threadId, lastTurnId?, cwd, excludeTurns: true, … }`，用 fork 响应里的新 thread id 报 `Started`。源 rollout 找不到或请求失败时不会改开空 thread，daemon 保留待分叉来源供重试。
- 主 turn 的 `turn/completed` 通知先保存原生 turn id，再报告 turn 完成。`lastTurnId` 固定分叉边界（含该 turn，Codex 0.171.0）；没有记录边界的旧会话或不支持该参数的版本里，分叉之后、第一条消息之前源会话的新内容也会被带进去。
- 分叉保留 rollout 已有的指令。Codex 0.171.0 会忽略 `thread/fork.developerInstructions`；如果覆盖 `system_prompt_append`，新 thread 在第一条消息前通过 `thread/inject_items` 收到更新（同续接）。
- 实测 Codex 0.171.0 在 `thread/fork` 响应时已写入子 thread 的 rollout。响应后、第一轮和指令注入前强制终止 app-server，新进程仍可用子 thread id 续接。分叉保留历史 turn id，子 thread 未开第一轮时，用同一个 `lastTurnId` 对它再次分叉也能保留对应历史。


## 原生会话导入

另起短生命周期的 app-server，`initialize` → `initialized` → `thread/list` → 关闭进程。请求按 `cwd` 精确过滤，取 `cli`、`vscode`、`appServer` 来源且 `archived: false`，按 `updated_at` 降序，由 app-server 提供游标。导入校验在同样的筛选条件上加 `includedThreadIds: [id]`，一次查询。adapter 复核返回的 canonical cwd 并跳过临时或非交互 thread。返回标题、第一条用户消息的短预览（若可得）、创建及更新时间（秒转毫秒）。

在 Codex 0.171.0 中，同一项目用本机模型替身分别完成一次交互式 `codex` 对话和一次 anycon app-server 对话，两条 thread 的 `source` 都是 `vscode`。上述 `sourceKinds` 列出了两条 thread，`includedThreadIds` 分别查到了对应 thread。anycon 列表只给由 anycon 创建的那条加上 `imported_session_id`。

接管走 `thread/resume`，按当前选项续接。有追加系统提示时，用 `thread/inject_items` 在首轮前发给同一个 thread，成功后才记录为已应用。副本走 `thread/fork`，原生来源没有 anycon 已记录的 turn 边界，使用首次发送时源对话的末尾。列表查询不会打开任何 thread。

## 回退

主 turn 的完成通知带原生 turn id，adapter 在更新分叉锚点前保存目标 turn 与之前的边界。检查点记录线程的 `historyMode`，非 `paginated` 或没有报告模式的线程返回 `codex_history_not_paginated`。回退另起 app-server，`thread/resume` 必须指向原线程，然后执行有时限的 `thread/revert { threadId, beforeTurnId }`。不会使用普通续接缺失时的重开路径。成功更新分叉锚点，文件留在工作目录。

### 实测

Codex 0.171.0，临时 `CODEX_HOME` 与项目，模型用本地 Responses SSE 替身。正常的 `thread/start`、`thread/fork` 子线程、`codex exec` 创建后用 `thread/resume` 打开的线程均报告 `paginated`。三者的 `thread/revert` 成功，下一次模型请求保留目标之前的 turn，排除目标和其后的 turn。回到首个 turn 之前的模型请求不含该线程旧对话。

独立 app-server 创建的 `vscode` 来源线程也通过导入用的 `thread/list { cwd, sourceKinds, includedThreadIds, archived: false }` 筛选，并在续接后按 anycon 首轮对应的 turn id 恢复到原生历史末尾。
