# Antigravity CLI adapter

`antigravity` / `Antigravity CLI` / `antigravity-acp`。默认命令 `agy acp`，配置在 `[agents.antigravity]`；没有安装时也出现在 `agent.list` 和 `doctor`。实现为 [ACP adapter](../acp/README.md) 的 profile，不多起一个进程；同一个 agent 的已挂载会话共用一条 ACP 连接。[ADR-69](../../../../docs/decisions.md#adr-69-antigravity-cli-走原生-acp-profile) 记线路实测和限制。

```toml
[agents.antigravity]
enabled = true
# command = "/absolute/path/to/agy acp"
# default_mode = "default"
```

安装：macOS / Linux `curl -fsSL https://antigravity.google/cli/install.sh | bash`；Windows `irm https://antigravity.google/cli/install.ps1 | iex`。登录：跑一次 `agy` 或 `agy acp --login`；API key 用户设置 `GEMINI_API_KEY`（例如用 daemon 的环境或 `[agents.antigravity.env]`）。adapter 不调 `authenticate`。

| agy ACP | anycon |
|---|---|
| `initialize`、`session/new` / `close` | 无 token 探测，`agentInfo.version` 优先；`-32000` → `not_authenticated` |
| `configOptions` (`model` / `thought_level` / `mode`) | 模型、思考等级和模式原样取值，经 `session/set_config_option` 设置；忽略旧字段 `models` 的合成 id |
| `default` / `accept-edits`、`auto`、`plan` | 前三项 normal，`plan` safe；只有 `auto` unattended；危险跳过权限的启动旗标不是模式 |
| `agentCapabilities._meta.antigravity.systemPrompt.append = true` | `capabilities.system_prompt`；新会话的规则和追加送到 `session/new.params._meta.antigravity.systemPrompt.append`，续接不重发、已有会话不接受修改 |
| `session/prompt`、`session/cancel` | 图像和文字、插话、取消；以最新 prompt 响应结束当前 turn；该 prompt 正常完成时确认对应的插话。被顶掉的响应不足以确认 |
| `session/request_permission` | 原生选项经 anycon 审批；等审批或提问时不能插话，已知待答则排到下一轮。普通开轮消息与自发轮撞上并被拒时，保留自发轮和待答请求，收尾时标记该批消息送达不确定 |
| `tool_call`、`tool_call_update` | PascalCase 的 `rawInput` 照常识别；shell 输出在形状完全匹配时去掉包装，保留退出码；编辑 diff 有旧文本表示修改 |
| `PromptResponse.usage` | `inputTokens` / `outputTokens` / `cachedReadTokens` / `cachedWriteTokens` → `turn_done.usage` 中对应字段，不另加思考 token；`usage_update` 给当前上下文窗口，不是套餐额度 |
| prompt 外的文字、思考、计划、工具、权限 | 自动开 turn；没有可靠的结束标志，按静默收尾：无待答请求和未结束工具时静默 30 秒（`acp::Timings::wake_quiet`）。模型两步之间常常静默好几秒，窗口短了会把一次唤醒拆成多个 turn；代价是活动结束后多显示「运行中」最多 30 秒。没有后台任务数，不保证空闲回收时保活 |
| `session/resume` / `session/load` / `session/close` | 续接（重放不显示）及空闲脱离，最后一个会话脱离后关进程 |

Antigravity 1.5.21 在 `initialize` 声明稳定的 `session/list`、`session/resume` 和 `loadSession`。已登录时可按项目目录发现并接管原生会话，导入副本不可用。接管时原生会话已存在，不能通过 `settings.system_prompt_append` 添加提示。

不提供 `no_push`（agy 1.5.21 的启动 `--settings` 不能可靠地在 ACP 下拒绝命令，见 ADR-69），派发时要明确关闭「不 push、不开 PR」。没有会话级 env、rewind、套餐占用百分比或斜杠命令列表事件；斜杠命令可按文字发送。

测试：`anycon-adapters` 的 `antigravity` / `acp_schema`、`anycon-daemon` 的 `acp_agent` 都用假 agent。真机探测和一条短 turn 默认忽略；**后一项耗额度**，可用测试名单独选探测：

```sh
ANYCON_REAL_AGENT_TESTS=1 cargo test -p anycon-adapters --test real_acp real_antigravity -- --ignored --nocapture
```
