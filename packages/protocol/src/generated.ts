/* eslint-disable */
// 由 `just gen` 从 schema/protocol.json 生成，不要手改。

export type ModeRisk = "normal" | "safe" | "dangerous";
export type ConfigOptionKind = "bool" | "select" | "text";
export type AgentStatus =
  ("ready" | "disabled" | "not_installed" | "not_authenticated" | "unsupported_version" | "error") | "loading";
/**
 * 上传的不是会话附件时，它的用途。
 */
export type BlobPurpose = "git_bundle";
/**
 * 一个目录为什么不能关联为项目（ADR-33 修订，daemon.md § 10）。
 */
export type LinkBlock = "hidden" | "sensitive" | "workspace" | "data_dir" | "filesystem_root";
/**
 * `rule.update` 的 `clear` 可以清空的可选字段。
 */
export type ClearableRuleField = "project";
/**
 * `todo.update` 的 `clear` 可以清空的可选字段。
 */
export type ClearableTodoField = "project" | "due_ms" | "repeat";
export type DeviceKind = ("daemon" | "web" | "cli" | "sdk") | "twin" | "mirror" | "unknown";
/**
 * 一项配置能不能被远程客户端改（ADR-43）。
 */
export type ConfigEditable = "any" | "tighten_only" | "local_only" | "no";
/**
 * 配置值的类型，客户端据此选控件。
 */
export type ConfigValueKind = "bool" | "int" | "duration" | "enum" | "text" | "list";
/**
 * 控制消息集合。方向见注释：D = 设备，H = hub。
 */
export type Control =
  | {
      client: ClientInfo;
      device_token?: string | null;
      preview_token?: string | null;
      protocol_version: number;
      type: "auth";
    }
  | {
      device_id: string;
      /**
       * 已配对且当前在线的对端。
       */
      peers_online: string[];
      /**
       * 这个 hub 会回应 [`Control::Ping`]。旧 hub 没有这个字段（反序列化为 false），
       * 它会丢弃无法解码的控制消息，所以客户端只在它为 true 时才发 `ping`。
       */
      ping?: boolean;
      quota?: Quota | null;
      server_time_ms: number;
      type: "auth_ok";
    }
  | {
      reason: AuthFailReason;
      type: "auth_fail";
    }
  | {
      match_id: string;
      type: "pair_begin";
    }
  | {
      expires_at_ms: number;
      type: "pair_registered";
    }
  | {
      match_id: string;
      type: "pair_join";
    }
  | {
      peer: string;
      role: PairRole;
      type: "pair_matched";
    }
  | {
      peer: string;
      type: "pair_confirm";
    }
  | {
      device_id?: string | null;
      device_token?: string | null;
      peer: string;
      type: "pair_done";
    }
  | {
      reason: PairFailReason;
      type: "pair_failed";
    }
  | {
      node: string;
      type: "enroll_begin";
    }
  | {
      enroll_id: string;
      expires_at_ms: number;
      node: string;
      type: "enroll_started";
    }
  | {
      enroll_id: string;
      expires_at_ms: number;
      peer: string;
      type: "enroll_request";
    }
  | {
      enroll_id: string;
      type: "enroll_cancel";
    }
  | {
      enroll_id?: string | null;
      reason: EnrollFailReason;
      type: "enroll_failed";
    }
  | {
      device: string;
      type: "revoke";
    }
  | {
      device: string;
      type: "peer_online";
    }
  | {
      device: string;
      type: "peer_offline";
    }
  | {
      label: string;
      peer: string;
      type: "preview_peer";
    }
  | {
      seq: number;
      to: string;
      type: "undeliverable";
    }
  | {
      dropped_seqs: number[];
      to: string;
      type: "queue_overflow";
    }
  | {
      seq: number;
      type: "queue_drop";
    }
  | {
      seq: number;
      to: string;
      type: "backpressure";
    }
  | {
      reason: DropReason;
      seq: number;
      type: "dropped";
    }
  | {
      retry_after_ms: number;
      to?: string | null;
      type: "rate_limited";
    }
  | {
      quota: Quota;
      type: "quota_update";
    }
  | {
      type: "rotate_token";
    }
  | {
      device_token: string;
      type: "token_rotated";
    }
  | {
      id: number;
      type: "ping";
    }
  | {
      id: number;
      type: "pong";
    };
export type AuthFailReason = "invalid" | "revoked" | "version" | "quota" | "protocol" | "suspended" | "unknown";
/**
 * 配对中的角色：daemon（或已配对设备代发）是 `host`，新设备是 `joiner`。
 * Noise XXpsk3 由 **joiner 发起**（initiator），host 是 responder。
 */
export type PairRole = "host" | "joiner";
export type PairFailReason = "not_found" | "timeout" | "peer_gone" | "rate_limited" | "quota" | "forbidden";
/**
 * `enroll_failed.reason`（ADR-36，protocol.md § 4.4）。
 */
export type EnrollFailReason =
  "forbidden" | "not_found" | "offline" | "rate_limited" | "quota" | "busy" | "timeout" | "peer_gone" | "cancelled";
export type DropReason = "too_large" | "not_paired" | "rate_limited";
/**
 * `session.diff` 比较的起点。
 */
export type DiffAgainst = "base" | "uncommitted";
export type DiffFileStatus = "added" | "modified" | "deleted" | "renamed";
/**
 * 接入期间 `handshake` 信封的 body。N = 新设备（initiator），D = daemon（responder）。
 */
export type EnrollFrame =
  | {
      /**
       * 仅 `code`：`true` = 请求已配对设备批准；`false` = 用「添加设备」主动生成的码。
       */
      approval?: boolean;
      hint: EnrollHint;
      method: EnrollMethod;
      /**
       * 16 字节随机数，hex。CPace 的 sid = N 的 nonce ‖ D 的 nonce。
       */
      nonce: string;
      type: "hello";
      v: number;
    }
  | {
      attempts_left?: number | null;
      /**
       * `code` / `password`：D 的 CPace 份额（32 字节，hex）。
       */
      cpace?: string | null;
      /**
       * D 的 16 字节随机数，hex。每条 `ready` 都带（和 N 本轮 `hello` 的 nonce 组成 sid）。
       */
      nonce?: string | null;
      reason?: EnrollRejectReason | null;
      retry_after_ms?: number | null;
      /**
       * 仅 `password`：节点盐（16 字节，hex）。
       */
      salt?: string | null;
      status: EnrollReplyStatus;
      type: "reply";
    }
  | {
      share: string;
      type: "cpace";
    }
  | {
      msg: string;
      type: "noise";
    };
/**
 * 接入方法。
 */
export type EnrollMethod = "scan" | "code" | "password";
/**
 * `EnrollReply.reason`（`status = rejected` 时）。
 */
export type EnrollRejectReason =
  | "method_disabled"
  | "password_not_set"
  | "backoff"
  | "locked"
  | "no_code"
  | "busy"
  | "denied"
  | "wrong_secret"
  | "expired"
  | "invalid"
  | "twin_not_allowed"
  | "mirror_not_allowed"
  | "unknown";
/**
 * `EnrollReply.status`。
 */
export type EnrollReplyStatus = "wait_approval" | "ready" | "rejected";
/**
 * 进行中的接入会话的状态（daemon 视角）。
 */
export type EnrollSessionStatus = "waiting_hello" | "wait_approval" | "ready";
/**
 * 节点口令解锁的状态。
 */
export type EnrollPasswordState = "enabled" | "disabled" | "locked";
/**
 * `node.enroll_resolved.result`。
 */
export type EnrollResult = "approved" | "denied" | "completed" | "failed" | "expired";
export type ErrorCode =
  | ("exists" | "not_found" | "internal")
  | "invalid"
  | "invalid_settings"
  | "agent_unavailable"
  | "node_busy"
  | "busy"
  | "already_resolved"
  | "forbidden"
  | "unsupported"
  | "protocol_mismatch";
/**
 * 会话事件。adapter 把各 agent 的原生事件翻译成这个集合（docs/spec/daemon.md § 8）。
 */
export type Event =
  | {
      message_count: number;
      message_id: string;
      scope: RewindScope;
      to_seq: number;
      /**
       * 非用户事件从开轮的序号算起，缺省沿用旧事件的 `to_seq`。
       */
      turn_seq?: number | null;
      type: "rewind";
    }
  | {
      attachments?: AttachmentRef[];
      by_device: string;
      content: string;
      message_id: string;
      type: "user_message";
    }
  | {
      message_id: string;
      turn_id: number;
      type: "turn_start";
    }
  | {
      text: string;
      type: "text_delta";
    }
  | {
      type: "text_done";
    }
  | {
      text: string;
      type: "thinking_delta";
    }
  | {
      duration_ms: number;
      type: "thinking_done";
    }
  | {
      category: ToolCategory;
      detail?: ToolCallDetail | null;
      id: string;
      input?: unknown;
      name: string;
      /**
       * 子 agent 内部的调用：启动这个子 agent 的那次调用（`category = subagent`）的 `id`。
       * 子 agent 再启动子 agent 时一层层指上去；主 agent 自己的调用不带。
       */
      parent_id?: string | null;
      title: string;
      type: "tool_call";
    }
  | {
      id: string;
      text: string;
      type: "tool_output_delta";
    }
  | {
      detail?: ToolResultDetail | null;
      id: string;
      is_error?: boolean;
      output?: unknown;
      type: "tool_result";
    }
  | {
      kind: FileChangeKind;
      path: string;
      type: "file_changed";
    }
  | {
      entries: PlanEntry[];
      type: "plan";
    }
  | {
      detail: PermissionDetail;
      expires_at_ms?: number | null;
      kind: PermissionKind;
      options: PermissionOption[];
      request_id: string;
      title: string;
      type: "permission";
    }
  | {
      /**
       * 设备答复时带的 `answers`（kind = question：`{ [question_id]: 字符串或字符串数组 }`），原样记下，
       * 客户端据此在历史里显示问题和回答。daemon 自己答复的（超时、取消、自动拒绝）没有。
       */
      answers?: {
        [k: string]: unknown;
      } | null;
      by_device: string;
      /**
       * 设备答复时附的话（拒绝的理由、跳过问题时的说明）。daemon 自己答复的没有。
       */
      message?: string | null;
      option_id?: string | null;
      request_id: string;
      type: "permission_resolved";
    }
  | {
      reason: TurnDoneReason;
      turn_id: number;
      type: "turn_done";
      usage?: Usage | null;
    }
  | {
      position?: number | null;
      queued_messages?: number | null;
      state: SessionStatus;
      type: "status";
    }
  | {
      settings: SessionSettings;
      type: "settings_changed";
    }
  | {
      title: string;
      type: "title_changed";
    }
  | {
      action: GitAction;
      /**
       * `sync_*` 和 `worktree_created` 时给 base。
       */
      base?: string | null;
      /**
       * 会话 worktree 的分支。
       */
      branch: string;
      /**
       * `sync_merged`：合进来的提交数；`worktree_created` / `worktree_restored`：从 `.worktreeinclude` 复制的文件数。
       */
      count?: number | null;
      /**
       * `sync_conflicts`：冲突的文件（最多 50 个）。
       */
      files?: string[];
      /**
       * `worktree_removed` 时是稳定取值：`branch_deleted`（分支一起删了，或者本来就不在了）/ `branch_kept`。
       * 其他动作是补充说明（英文，调试用；比如 `worktree_failed` 的原因、`.worktreeinclude` 超过上限没复制完）。
       */
      note?: string | null;
      type: "git";
    }
  | {
      code: string;
      /**
       * `code = usage_limit`：触到的是账号级的窗口还是特定模型的窗口。只有上游明确给出限额类型时才有；
       * 缺省 = 不知道。
       */
      limit_scope?: LimitScope | null;
      message: string;
      recoverable: boolean;
      /**
       * 限额类错误（`usage_limit`，有时 `rate_limited`）：限额恢复的时间。和 `Notice.resets_at_ms` 同语义；
       * 上游没给就缺省，不估算。
       */
      resets_at_ms?: number | null;
      type: "error";
    }
  | {
      /**
       * workflow 里的各个 agent，按 `index` 升序；非 workflow 为空。
       */
      agents?: TaskAgent[];
      /**
       * agent 给任务的 id（Claude Code 的 `task_id`；Codex 子 agent 的 thread id）。会话内唯一。
       */
      id: string;
      kind: TaskKind;
      /**
       * 任务最近一次调用的工具名。
       */
      last_tool?: string | null;
      /**
       * workflow 的阶段，按 `index` 升序；非 workflow 为空。
       */
      phases?: TaskPhase[];
      status: TaskStatus;
      /**
       * agent 给的进度 / 结果摘要。
       */
      summary?: string | null;
      /**
       * workflow 的名字 / 任务描述。
       */
      title: string;
      /**
       * 启动这个任务的 `tool_call` 的 `id`（Claude Code 的 `tool_use_id`；Codex 的 collab agent 调用 item id）。
       * 客户端据此把进度挂在那个工具块上；对不上时单独成块。
       */
      tool_id?: string | null;
      type: "task";
      usage?: TaskUsage | null;
    }
  | {
      code: string;
      level: NoticeLevel;
      /**
       * agent 给的原文（通常是英文），可能是空串。`command_output` 里是本地命令的输出，可能多行。
       */
      message: string;
      /**
       * `code = model_fallback`：原来的模型。
       */
      model_from?: string | null;
      /**
       * `code = model_fallback`：实际使用的模型。
       */
      model_to?: string | null;
      /**
       * `code = rate_limit`：限额恢复的时间。
       */
      resets_at_ms?: number | null;
      type: "notice";
    }
  | {
      /**
       * `retrying`：这是第几次重试（从 1 开始）。
       */
      attempt?: number | null;
      /**
       * `retrying`：距下一次重试的毫秒数。
       */
      delay_ms?: number | null;
      /**
       * `retrying`：最多重试几次。
       */
      max_attempts?: number | null;
      /**
       * `retrying`：触发重试的错误摘要，如 `529 overloaded_error`。
       */
      reason?: string | null;
      state: ActivityState;
      type: "activity";
    }
  | {
      message_id: string;
      state: MessageDeliveryState;
      type: "message_delivery";
    }
  | {
      kind: AgentInputKind;
      /**
       * `attachments`、`merged`：这段文字属于哪几条用户消息。
       */
      message_ids?: string[];
      /**
       * `permission_reply`：答复的是哪个权限请求。
       */
      request_id?: string | null;
      /**
       * agent 收到的原文。超过事件的大小上限时截断，`truncated = true`。
       */
      text: string;
      truncated?: boolean;
      type: "agent_input";
    }
  | {
      type: "unknown";
    };
export type RewindScope = "conversation" | "files" | "both" | "unknown";
export type ToolCategory = "shell" | "file_edit" | "file_read" | "search" | "web" | "subagent" | "mcp" | "other";
export type EditKind = "edit" | "write" | "delete" | "move";
export type FileChangeKind = "created" | "modified" | "deleted";
export type PlanStatus = "pending" | "in_progress" | "completed";
export type PermissionKind = "tool" | "plan" | "question" | "mode_change" | "other";
/**
 * 借用 ACP 的枚举，客户端据此选图标和颜色。
 */
export type PermissionOptionKind = "allow_once" | "allow_always" | "reject_once" | "reject_always";
export type TurnDoneReason = "completed" | "cancelled" | "error" | "max_turns" | "budget";
export type SessionStatus =
  ("starting" | "running" | "waiting_permission" | "idle" | "ended" | "error") | "queued" | "interrupted";
/**
 * `Event::Git` 的动作。
 */
export type GitAction =
  | ("sync_up_to_date" | "sync_merged" | "sync_conflicts" | "sync_aborted")
  | "worktree_created"
  | "worktree_failed"
  | "worktree_removed"
  | "worktree_kept"
  | "worktree_restored"
  | "worktree_missing";
/**
 * `Event::Error.limit_scope`：用量限额的范围。
 */
export type LimitScope = "account" | "model";
/**
 * workflow 里一个 agent 的状态。
 */
export type TaskAgentState = ("running" | "done" | "failed") | "queued" | "skipped";
/**
 * `Event::Task` 的任务种类。
 */
export type TaskKind = "other" | "workflow" | "subagent" | "shell";
/**
 * `Event::Task` 的任务状态。`Running` 以外的三个是收尾状态（终态）：Claude Code 的任务进入终态后不会再变；
 * Codex 的子 agent 是一个可以再收到输入的 thread，`Completed` 之后收到新输入、开始新 turn 就会回到 `Running`。
 * 所以终态只说明「这一刻不在跑」，不保证同一个 `id` 以后不会再有快照；客户端始终以最新的一条为准。
 */
export type TaskStatus = ("running" | "completed" | "failed") | "cancelled";
/**
 * `Event::Notice` 的级别。
 */
export type NoticeLevel = "info" | "warning";
/**
 * `Event::Activity` 的状态。
 */
export type ActivityState = "none" | "retrying" | "compacting";
/**
 * `Event::MessageDelivery` 的状态。目前只有 `uncertain`；未来如有别的取值，客户端把不认识的当成没有标记。
 */
export type MessageDeliveryState = "uncertain";
/**
 * `Event::AgentInput` 的种类。之后可能多出新的值，客户端把不认识的按 `unknown` 显示原文。
 */
export type AgentInputKind =
  | "unknown"
  | "attachments"
  | "merged"
  | "permission_reply"
  | "instructions_changed"
  | "mirror_instructions"
  | "mirror_tools"
  | "mirror_reviewer";
/**
 * 流程里的一个步骤或构件，`kind` 是标签（§ 30.2）。
 * `Unknown` 接住这个版本不认识的 `kind`，daemon 校验时拒绝。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowNode =
  | {
      /**
       * 这一步的文件改动留下还是丢掉。
       */
      changes?: FlowChanges;
      /**
       * 匹配 `[a-z0-9_]{1,32}`，一份流程里不重复。
       */
      id: string;
      /**
       * 要带进消息的上游输出，最多 8 个。
       */
      inputs?: FlowInput[];
      kind: "agent";
      /**
       * 这一步要交出的输出字段，最多 8 个。
       */
      outputs?: {
        [k: string]: FlowOutput;
      };
      /**
       * 说明，1–8192 字节，原样放在消息开头。
       */
      prompt: string;
      /**
       * 出错后自动重来几次，0..=3。
       */
      retries?: number;
      /**
       * 用的角色名，必须在 `Flow.roles` 里。
       */
      role: string;
      /**
       * 单行，1–80 个码点；缺省显示 `id`。
       */
      title?: string | null;
    }
  | {
      form: FlowGateForm;
      id: string;
      kind: "gate";
      /**
       * 给放行的人看的说明，≤ 1 KiB。
       */
      note?: string | null;
      /**
       * `review` 形式：要人审的 `list` 字段；`confirm` 形式不能带。
       */
      of?: FlowRef | null;
      options?: FlowOption[];
      title?: string | null;
    }
  | {
      id: string;
      kind: "check";
      name: string;
      title?: string | null;
    }
  | {
      id: string;
      inputs?: FlowInput[];
      kind: "judge";
      question: string;
      retries?: number;
      title?: string | null;
      values: string[];
    }
  | {
      branches: FlowBranch[];
      id: string;
      kind: "choice";
      otherwise?: FlowNode[];
      title?: string | null;
    }
  | {
      /**
       * 同时执行的 2–8 个非空分支。
       */
      branches: FlowLaneBody[];
      /**
       * 构件的唯一标识符。
       */
      id: string;
      kind: "parallel";
      /**
       * 合并冲突时使用的角色和提示。
       */
      resolve?: FlowResolve | null;
      /**
       * 单行标题，缺省显示标识符。
       */
      title?: string | null;
    }
  | {
      body: FlowNode[];
      id: string;
      kind: "loop";
      /**
       * 1..=20。
       */
      max: number;
      title?: string | null;
      until: FlowCond;
    }
  | {
      body: FlowNode[];
      id: string;
      kind: "map";
      /**
       * 1..=50，不能小于 `over` 那个 `list` 的 `max_items`。
       */
      max: number;
      /**
       * 指向一个 `list` 字段。
       */
      over: FlowRef;
      /**
       * 最多同时执行几条，1–8；缺省 1，串行执行。
       */
      parallel?: number;
      /**
       * 并行执行时解决合并冲突的角色和提示。
       */
      resolve?: FlowResolve | null;
      title?: string | null;
    }
  | {
      kind: "unknown";
    };
/**
 * `agent` 步骤的文件改动去留（§ 30.2 `changes`）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowChanges = "keep" | "discard" | "unknown";
/**
 * `agent` 步骤的一个输出字段的类型，`type` 是标签（§ 30.2 `FlowOutput`）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowOutput =
  | {
      type: "enum";
      values: string[];
    }
  | {
      type: "number";
    }
  | {
      max_bytes?: number | null;
      type: "text";
    }
  | {
      fields: string[];
      max_items: number;
      type: "list";
    }
  | {
      type: "unknown";
    };
/**
 * `gate` 的形式（§ 30.2）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowGateForm = "question" | "confirm" | "review" | "unknown";
/**
 * 比较符。`eq` / `ne` 用于枚举和数字，其余四种只用于数字（§ 30.3 `cond`）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowOp = ("eq" | "ne" | "lt" | "le" | "gt" | "ge") | "unknown";
/**
 * 比较的右值：文字（枚举的取值）或数字。
 */
export type FlowValue = string | number;
/**
 * 问题代码（§ 30.3 的两张表）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowIssueCode =
  | (
      | "format"
      | "unsupported"
      | "size"
      | "id"
      | "role"
      | "field"
      | "ref"
      | "cond"
      | "map_over"
      | "gate_of"
      | "empty"
      | "too_many_dispatches"
    )
  | "parallel_gate"
  | "too_parallel"
  | "ungated_map"
  | "unknown";
export type JudgeErrorCode =
  | "timeout"
  | "network"
  | "http"
  | "auth"
  | "rate_limited"
  | "bad_output"
  | "agent_failed"
  | "cancelled"
  | "internal"
  | "unknown";
/**
 * 一项是谁记的。
 */
export type TodoSourceKind = "device" | "local" | "agent" | "twin" | "repeat" | "unknown";
/**
 * 合并的完成方式（§ 30.21）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowMergeHow = "clean" | "agent" | "human" | "dropped" | "unknown";
/**
 * `FlowExec.status`（§ 30.5）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowExecStatus = "running" | "waiting" | "ok" | "failed" | "unknown";
/**
 * 人对 gate 的决定（§ 30.9）。
 */
export type FlowGateDecision = "approve" | "stop";
/**
 * `status = running` 但此刻没在往下走的原因（§ 30.7）；算出来的，不存。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowHold = "judge" | "node_paused" | "capacity" | "unknown";
/**
 * 运行暂停的原因（§ 30.10）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowPauseReason =
  | ("check" | "judge")
  | "user"
  | "limit"
  | "deadline"
  | "budget"
  | "loop_max"
  | "no_progress"
  | "error"
  | "bad_output"
  | "stuck"
  | "taken_over"
  | "usage_limit"
  | "git_state"
  | "worktree"
  | "agent_unavailable"
  | "merge_conflict"
  | "node_unavailable"
  | "unknown";
/**
 * 车道的执行和合并状态（§ 30.21）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowLaneStatus = "running" | "done" | "merging" | "conflict" | "unknown";
/**
 * anycon 建的 worktree 现在的状态。
 */
export type WorktreeState = "creating" | "active" | "kept" | "removed" | "missing" | "failed";
/**
 * `FlowRun.status`（§ 30.5）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowRunStatus = "running" | "waiting" | "paused" | "done" | "cancelled" | "unknown";
/**
 * [`TodoEventData::FlowFinished`] 的结局。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type FlowRunOutcome = "unknown" | "done" | "cancelled";
/**
 * 恢复时可以清掉的上限（§ 30.10）。
 */
export type FlowClearLimit = "deadline_ms";
/**
 * 人在循环暂停时的选择（§ 30.10）。
 */
export type FlowLoopDecision = "again" | "proceed";
/**
 * 人在合并冲突暂停时的选择（§ 30.21）。
 */
export type FlowMergeAction = "agent" | "resolved" | "drop";
/**
 * 清单项派出的会话现在的情况（算出来的，不存；`Todo.activity`）。
 */
export type TodoActivity = "working" | "waiting" | "review" | "unknown";
/**
 * 清单项的处理人；旧节点没有这个字段时由人处理。
 */
export type TodoHandler = "me" | "twin" | "unknown";
/**
 * `kind = interval` 的规则在哪些日子里生效（`TodoRepeat.days`）。
 */
export type TodoRepeatDays = "daily" | "weekdays" | "weekly" | "unknown";
/**
 * 周期项的重复方式（`TodoRepeat.kind`）。
 */
export type TodoRepeatKind = "daily" | "weekdays" | "weekly" | "interval" | "unknown";
/**
 * 清单项的状态。这一步 daemon 不限制状态之间怎么转。
 */
export type TodoState = "open" | "working" | "waiting" | "review" | "done" | "dropped";
/**
 * `fs.read` 返回内容的方式。
 */
export type FsReadEncoding = "text" | "base64";
export type IntegrationCapability = "receive.http" | "receive.poll" | "receive.stream" | "send.text" | "reply.text";
export type IntegrationEventKind = "signal" | "message";
export type IntegrationPluginSendResult =
  | {
      external_id?: string | null;
      status: "sent";
    }
  | {
      retry_after_ms?: number | null;
      status: "retry";
    }
  | {
      status: "failed";
    }
  | {
      status: "uncertain";
    }
  | {
      status: "unauthorized";
    };
export type IntegrationAction = "inbox" | "send";
export type IntegrationCondition = "ready" | "starting" | "paused" | "failed";
export type IntegrationMode = "local" | "hosted" | "passthrough";
export type IntegrationDeliveryState = "queued" | "sending" | "sent" | "failed" | "uncertain" | "canceled";
/**
 * 运行插件 `entry` 所需的运行时。清单不写就是可执行文件；`Node` 表示 `entry` 是一个 `.mjs` 文件，由本机的
 * Node.js 运行。
 */
export type IntegrationRuntime = "node";
export type IntegrationWebhookResult =
  | {
      kind: "reject";
    }
  | {
      kind: "ignore";
    }
  | {
      challenge: string;
      kind: "challenge";
    }
  | {
      events: IntegrationEvent[];
      kind: "events";
    };
/**
 * `anthropic` 格式后端的思考深度（`effort`）。
 */
export type JudgeEffort = "low" | "medium" | "high" | "xhigh" | "max";
export type JudgeApiFormat = "anthropic" | "openai" | "unknown";
export type JudgeBackendKind = "api" | "agent" | "unknown";
export type JudgeProblem = "no_key" | "agent_missing" | "agent_unsupported" | "unknown";
/**
 * 信封种类。hub 对每种的处理见 docs/protocol.md § 3。
 */
export type Kind = "handshake" | "data" | "notify" | "control";
/**
 * 两端在开轮、取消和结束时传递的轮次标识。
 */
export type MirrorTurnId =
  | {
      /**
       * B 随机生成的连接代，使用小写带连字符的 UUID 文本。接收方须校验格式。
       */
      generation: string;
      /**
       * 序号在这一代内从 1 递增。
       */
      sequence: number;
      type: "user";
    }
  | {
      marker: number;
      type: "source";
    };
/**
 * 检查的结论（§ 30.18「结果」）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type MirrorCheckVerdict = "pass" | "fail" | "unknown";
/**
 * 远程检查的状态（§ 30.22）。
 * 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
 */
export type MirrorCheckStatus = "running" | "done" | "failed" | "cancelled" | "unknown";
/**
 * B → A，给模型的一个工具结果内容块。
 */
export type MirrorContent =
  | {
      text: string;
      type: "text";
    }
  | {
      data: string;
      mime: string;
      type: "image";
    };
/**
 * A → B，一个源运行对项目节点可见的事件。
 */
export type MirrorEvent =
  | {
      event: Event;
      type: "session";
    }
  | {
      detail: PermissionDetail;
      /**
       * 可选的答复时限，单位为毫秒。
       */
      expires_in_ms?: number | null;
      kind: PermissionKind;
      options: PermissionOption[];
      request_id: string;
      title: string;
      type: "permission";
    }
  | {
      request_id: string;
      type: "permission_withdrawn";
    }
  | {
      marker: number;
      type: "turn_started";
    }
  | {
      reason: TurnDoneReason;
      turn: MirrorTurnId;
      type: "turn_done";
      usage?: Usage | null;
    }
  | {
      tasks: number;
      type: "background";
    }
  | {
      title: string;
      type: "title";
    }
  | {
      code?: number | null;
      error?: string | null;
      type: "exited";
    }
  | {
      message: string;
      type: "disconnected";
    }
  | {
      type: "unknown";
    };
/**
 * 主人确认（节点口令）现在能不能用。
 */
export type OwnerConfirmStatus = "ready" | "unset" | "untrusted";
export type UpdateReason =
  | (
      | "remote_disabled"
      | "no_update"
      | "busy"
      | "already_rolled_back"
      | "unsupported_installation"
      | "check_failed"
      | "download_failed"
      | "provenance_failed"
      | "invalid_archive"
      | "version_probe_failed"
      | "install_failed"
      | "interrupted"
      | "startup_failed"
      | "health_timeout"
      | "snapshot_failed"
      | "restore_failed"
      | "unknown"
    )
  | "check_disabled";
export type UpdateManagedBy =
  "installer" | "homebrew" | "cargo" | "dev" | "readonly" | "unmanaged" | "root" | "unsupported" | "unknown";
export type UpdatePhase =
  | "idle"
  | "downloading"
  | "verifying"
  | "waiting_for_idle"
  | "installing"
  | "rolling_back"
  | "updated"
  | "rolled_back"
  | "failed"
  | "unknown";
/**
 * 节点配置 `worktree.default` 的取值，也是 `SessionWorkspace` 的两种模式。
 */
export type SessionWorkspaceMode = "local" | "worktree";
/**
 * 日志级别，`node.logs` 的最低级别过滤。
 */
export type NodeLogLevel = "trace" | "debug" | "info" | "warn" | "error";
/**
 * `node.security_event.kind`。
 */
export type SecurityEventKind =
  | "device_enrolled"
  | "password_failures"
  | "password_locked"
  | "password_changed"
  | "settings_changed"
  | "twin_linked"
  | "twin_unlinked"
  | "mirror_source_linked"
  | "mirror_source_unlinked"
  | "mirror_target_linked"
  | "mirror_target_unlinked"
  | "mirror_target_trust_on"
  | "mirror_target_trust_off"
  | "direct_enabled"
  | "direct_disabled"
  | "unknown";
export type NotifyCategory =
  | ("permission_requested" | "turn_finished" | "error" | "session_idle")
  | "follow_up"
  | "twin_question"
  | "flow_waiting"
  | "enroll_requested"
  | "security";
/**
 * 隧道里响应体的编码。`gzip`：`DATA` 帧拼起来是 gzip 流，预览页要先解压；`headers` 里已经去掉
 * `content-encoding` / `content-length`。
 */
export type PreviewBodyEncoding = "identity" | "gzip";
/**
 * 端口探测是否可用。`unavailable`：这台机器上没有可用的探测手段（如没有 `lsof`），只能预览配置里允许的端口。
 */
export type PreviewDetection = "ok" | "unavailable";
export type PreviewGoawayCode = "expired" | "closed" | "revoked" | "disabled" | "port_not_allowed" | "shutdown";
/**
 * 这个端口为什么允许预览（spec/daemon.md § 19.3）。
 */
export type PreviewPortSource = "session" | "workspace" | "config";
/**
 * daemon 拒绝隧道握手的原因（握手回复 `0x01` 后面的 UTF-8 串）。这一条不受 Noise 保护，只能当提示用。
 */
export type PreviewRejectReason =
  ("expired" | "port_not_allowed" | "disabled" | "malformed") | "unknown_ticket" | "label_mismatch" | "busy";
export type PreviewResetCode =
  "internal" | "refused" | "timeout" | "too_large" | "cancelled" | "flow_control" | "protocol" | "limit";
/**
 * 项目从哪来。
 */
export type ProjectKind = "folder" | "linked";
/**
 * 第一条消息里的一段是从哪里来的（`PromptSegment.kind`）。`title` / `body` 是人写的（或照抄模板的），其余是 daemon 加的，
 * 只有 `earlier_reports` 和 `twin_note` 里是 agent / Twin 写的内容。
 */
export type PromptSegmentKind =
  "title" | "body" | "earlier_reports" | "state_usage" | "closing_report" | "no_push" | "twin_note" | "unknown";
export type PullRequestState = "open" | "draft" | "merged" | "closed";
/**
 * 一条内层消息。解码时按字段判别：有 `method` 且有 `id` 是请求，有 `method` 无 `id` 是通知，否则是响应。
 */
export type RpcMessage = RpcRequest | RpcNotification | RpcResponse;
export type RpcId = number | string;
/**
 * 规则是怎么来的。
 */
export type RuleSourceKind = "manual" | "answer" | "extracted" | "agent" | "unknown";
/**
 * 规则的状态。
 */
export type RuleStatus = "pending" | "active" | "disabled" | "rejected" | "unknown";
/**
 * 规则在节点之间的同步范围，由客户端同步（docs/spec/daemon.md § 23.8）。
 */
export type RuleSync = "node" | "group" | "unknown";
/**
 * `rule.add` 的调用方可以声明的来源种类（`extracted` 只有 daemon 自己提炼时才有，`agent` 由 `agent: true` 决定）。
 */
export type RuleAddSourceKind = "manual" | "answer";
/**
 * `rule.add` 可以直接给的状态。
 */
export type RuleAddStatus = "active" | "pending" | "disabled" | "rejected";
export type ExtractRunStatus = "running" | "done" | "failed" | "unknown";
export type ExtractTrigger = "manual" | "auto" | "unknown";
/**
 * 派发时生效的规则没有注入的原因（`TodoEventData::Dispatched.rules_skipped`）。
 */
export type RulesSkipped = "unsupported" | "unknown";
/**
 * 归档 / 删除会话时怎么处理它的 worktree。
 */
export type WorktreeDisposal = "auto" | "keep" | "remove";
/**
 * 会话在哪里工作。`session.create` 不带时是 `local`（线路上不猜默认值；客户端按节点的
 * `worktree.default` 和用户上次的选择决定要不要带 `worktree`）。
 */
export type SessionWorkspace =
  | {
      mode: "local";
    }
  | {
      /**
       * 从哪个 ref 开分支：本地分支名、`origin/main` 这样的远端跟踪分支、标签，或提交 SHA。daemon 把分支 / 标签写法
       * 规范成完整引用名记下（`refs/heads/main`、`refs/remotes/origin/main`、`refs/tags/v1.0`；展示时去掉前缀），其他能解析成提交的
       * 写法（`HEAD`、`HEAD~1`…）只记解析出的提交，不再按名字重新解析。缺省 = `workspace.branches` 的 `default_base`。
       */
      base?: string | null;
      /**
       * 新分支的完整名字，必须是还不存在的分支。缺省 = `<worktree.branch_prefix>/<slug>`，
       * slug 由 daemon 从第一条消息里的英文单词生成，取不到就随机两个词。
       */
      branch?: string | null;
      mode: "worktree";
    };
/**
 * `session.set_settings` 里可以被「清除」的字段。`SessionSettings` 的 `Option` 字段在线路上
 * 缺省和 `null` 等价、都表示「保持不变」，所以要清掉一个值得在 `clear` 里点名；`options` 不在
 * 这里：它的键值为 `null` 就是删键。
 */
export type ClearableSetting =
  ("thinking" | "mode" | "system_prompt_append" | "max_turns" | "max_budget_usd") | "model" | "env";
export type SyncOutcome = "up_to_date" | "merged" | "conflicts" | "aborted";
/**
 * 「经过」里的一条：只追加，没有修改、删除一条的方法；删除这一项时一起删。
 */
export type TodoEvent = {
  /**
   * 这一项内从 1 递增。
   */
  seq: number;
  ts_ms: number;
} & TodoEvent1;
export type TodoEvent1 =
  | {
      agent: string;
      by: TodoActor;
      kind: "dispatched";
      no_push: boolean;
      /**
       * 注入这个会话的系统提示的规则（`rule.*`，docs/spec/daemon.md § 23.5），按在文字里的顺序。没有注入时缺省（旧 daemon 的记录也没有）。
       */
      rules?: string[];
      /**
       * 有生效的规则、但没有注入的原因。
       */
      rules_skipped?: RulesSkipped | null;
      session_id: string;
      workspace_mode: SessionWorkspaceMode;
    }
  | {
      kind: "result";
      /**
       * 这一轮是流程运行结束之后在它的某个会话里做的（docs/spec/daemon.md § 30.11）：那次运行的 id。普通派发会话的结果没有，
       * 旧 daemon 的记录也没有。
       */
      run_id?: string | null;
      session_id: string;
      text: string;
      truncated: boolean;
      turn: number;
    }
  | {
      by: TodoActor;
      from: TodoState;
      kind: "state";
      to: TodoState;
    }
  | {
      done?: boolean;
      kind: "handed_back";
      reason: string;
      run_id?: string | null;
    }
  | {
      by: TodoActor;
      kind: "taken_over";
      node_id?: string | null;
    }
  | {
      action: TwinAction;
      kind: "twin_decision";
      reason: string;
      run_id: string;
      skip_detail?: string | null;
      skip_reason?: TwinSkipReason | null;
    }
  | {
      kind: "twin_question";
      question_id: string;
    }
  | {
      by: TodoActor;
      from: TodoHandler;
      kind: "handler";
      to: TodoHandler;
    }
  | {
      at_ms: number;
      kind: "repeat_created";
      manual?: boolean;
      todo_id: string;
    }
  | {
      at_ms: number;
      kind: "repeat_skipped";
    }
  | {
      kind: "remote_dispatched";
      node_id: string;
      session_id: string;
      todo_id: string;
    }
  | {
      kind: "remote_result";
      node_id: string;
      session_id: string;
      text: string;
    }
  | {
      event: PrEventKind;
      kind: "pr_event";
      session_id: string;
      url?: string | null;
    }
  | {
      kind: "state_usage";
      /**
       * `todo.state_get` / `state_list` / `state_unseen` 的次数。
       */
      reads: number;
      session_id: string;
      turn: number;
      /**
       * `todo.state_set` / `state_delete` 的次数。
       */
      writes: number;
    }
  | {
      by: TodoActor;
      flow_id: string;
      flow_name: string;
      kind: "flow_started";
      /**
       * 返工运行：对哪一次运行的交付提出的修改（§ 30.6「返工」）。
       */
      rework_of?: string | null;
      run_id: string;
    }
  | {
      kind: "flow_waiting";
      node?: string | null;
      reason: string;
      run_id: string;
    }
  | {
      by: TodoActor;
      kind: "flow_resumed";
      run_id: string;
    }
  | {
      /**
       * 这次运行一共派发了几次。
       */
      dispatches: number;
      kind: "flow_finished";
      outcome: FlowRunOutcome;
      run_id: string;
    }
  | {
      kind: "unknown";
    };
export type TwinAction = "dispatch" | "ask_user" | "ask_advisor" | "wait" | "hand_back" | "done" | "unknown";
export type TwinSkipReason =
  ("invalid" | "out_of_scope" | "no_capacity" | "budget" | "unknown") | "remote_unavailable" | "remote_refused";
/**
 * [`TodoEventData::PrEvent`] 的种类。
 */
export type PrEventKind = "merged" | "checks_failed" | "closed" | "reviewed" | "unknown";
/**
 * 「经过」里的一条的内容；`kind` 是线路上的标签。
 */
export type TodoEventData =
  | {
      agent: string;
      by: TodoActor;
      kind: "dispatched";
      no_push: boolean;
      /**
       * 注入这个会话的系统提示的规则（`rule.*`，docs/spec/daemon.md § 23.5），按在文字里的顺序。没有注入时缺省（旧 daemon 的记录也没有）。
       */
      rules?: string[];
      /**
       * 有生效的规则、但没有注入的原因。
       */
      rules_skipped?: RulesSkipped | null;
      session_id: string;
      workspace_mode: SessionWorkspaceMode;
    }
  | {
      kind: "result";
      /**
       * 这一轮是流程运行结束之后在它的某个会话里做的（docs/spec/daemon.md § 30.11）：那次运行的 id。普通派发会话的结果没有，
       * 旧 daemon 的记录也没有。
       */
      run_id?: string | null;
      session_id: string;
      text: string;
      truncated: boolean;
      turn: number;
    }
  | {
      by: TodoActor;
      from: TodoState;
      kind: "state";
      to: TodoState;
    }
  | {
      done?: boolean;
      kind: "handed_back";
      reason: string;
      run_id?: string | null;
    }
  | {
      by: TodoActor;
      kind: "taken_over";
      node_id?: string | null;
    }
  | {
      action: TwinAction;
      kind: "twin_decision";
      reason: string;
      run_id: string;
      skip_detail?: string | null;
      skip_reason?: TwinSkipReason | null;
    }
  | {
      kind: "twin_question";
      question_id: string;
    }
  | {
      by: TodoActor;
      from: TodoHandler;
      kind: "handler";
      to: TodoHandler;
    }
  | {
      at_ms: number;
      kind: "repeat_created";
      manual?: boolean;
      todo_id: string;
    }
  | {
      at_ms: number;
      kind: "repeat_skipped";
    }
  | {
      kind: "remote_dispatched";
      node_id: string;
      session_id: string;
      todo_id: string;
    }
  | {
      kind: "remote_result";
      node_id: string;
      session_id: string;
      text: string;
    }
  | {
      event: PrEventKind;
      kind: "pr_event";
      session_id: string;
      url?: string | null;
    }
  | {
      kind: "state_usage";
      /**
       * `todo.state_get` / `state_list` / `state_unseen` 的次数。
       */
      reads: number;
      session_id: string;
      turn: number;
      /**
       * `todo.state_set` / `state_delete` 的次数。
       */
      writes: number;
    }
  | {
      by: TodoActor;
      flow_id: string;
      flow_name: string;
      kind: "flow_started";
      /**
       * 返工运行：对哪一次运行的交付提出的修改（§ 30.6「返工」）。
       */
      rework_of?: string | null;
      run_id: string;
    }
  | {
      kind: "flow_waiting";
      node?: string | null;
      reason: string;
      run_id: string;
    }
  | {
      by: TodoActor;
      kind: "flow_resumed";
      run_id: string;
    }
  | {
      /**
       * 这次运行一共派发了几次。
       */
      dispatches: number;
      kind: "flow_finished";
      outcome: FlowRunOutcome;
      run_id: string;
    }
  | {
      kind: "unknown";
    };
export type TwinDecisionOutcome = "executed" | "skipped" | "unknown";
export type TwinRunResult = "done" | "idle" | "budget" | "failed" | "cancelled" | "unknown";
export type TwinTrigger = ("todo" | "session" | "answer" | "tick" | "manual" | "unknown") | "pr";
export type TwinState = "running" | "idle" | "paused" | "disabled" | "not_configured" | "budget" | "unknown";
export type TwinQuestionStatus = "open" | "answered" | "void" | "unknown";
export type ClearableTwinField = "agent" | "model" | "mode" | "unknown";

/**
 * 仅用于导出 schema，不在线上传输。字段名即 TS / Python 的类型名。
 */
export interface ProtocolSchema {
  agent_diagnose_params: AgentDiagnoseParams;
  agent_diagnose_result: AgentDiagnoseResult;
  agent_host: AgentHost;
  agent_info: AgentInfo;
  agent_list_params: AgentListParams;
  agent_list_result: AgentListResult;
  agent_usage_params: AgentUsageParams;
  agent_usage_result: AgentUsageResult;
  attachment_ref: AttachmentRef;
  blob_get_params: BlobGetParams;
  blob_get_result: BlobGetResult;
  blob_id_params: BlobIdParams;
  blob_purpose: BlobPurpose;
  blob_put_begin_params: BlobPutBeginParams;
  blob_put_begin_result: BlobPutBeginResult;
  blob_put_chunk_params: BlobPutChunkParams;
  browse_entry: BrowseEntry;
  clearable_rule_field: ClearableRuleField;
  clearable_todo_field: ClearableTodoField;
  client_info: ClientInfo;
  config_change: ConfigChange;
  config_editable: ConfigEditable;
  config_item: ConfigItem;
  config_value_kind: ConfigValueKind;
  control: Control;
  diff_against: DiffAgainst;
  diff_file: DiffFile;
  diff_file_status: DiffFileStatus;
  empty: Empty;
  enroll_fail_reason: EnrollFailReason;
  enroll_frame: EnrollFrame;
  enroll_hint: EnrollHint;
  enroll_info: EnrollInfo;
  enroll_method: EnrollMethod;
  enroll_password_state: EnrollPasswordState;
  enroll_password_status: EnrollPasswordStatus;
  enroll_reject_reason: EnrollRejectReason;
  enroll_reply_status: EnrollReplyStatus;
  enroll_result: EnrollResult;
  enroll_session_status: EnrollSessionStatus;
  error_code: ErrorCode;
  event: Event;
  flow: Flow;
  flow_at: FlowAt;
  flow_bounds: FlowBounds;
  flow_changed: FlowChanged;
  flow_changes: FlowChanges;
  flow_checks_params: FlowChecksParams;
  flow_checks_result: FlowChecksResult;
  flow_cond: FlowCond;
  flow_config: FlowConfig;
  flow_config_changed: FlowConfigChanged;
  flow_config_get_result: FlowConfigGetResult;
  flow_config_set_params: FlowConfigSetParams;
  flow_draft_params: FlowDraftParams;
  flow_draft_result: FlowDraftResult;
  flow_exec: FlowExec;
  flow_exec_error: FlowExecError;
  flow_exec_status: FlowExecStatus;
  flow_gate_answer_params: FlowGateAnswerParams;
  flow_gate_form: FlowGateForm;
  flow_gate_wait: FlowGateWait;
  flow_hold: FlowHold;
  flow_id_params: FlowIdParams;
  flow_input: FlowInput;
  flow_issue: FlowIssue;
  flow_issue_code: FlowIssueCode;
  flow_limits: FlowLimits;
  flow_list_result: FlowListResult;
  flow_node: FlowNode;
  flow_op: FlowOp;
  flow_output: FlowOutput;
  flow_pause: FlowPause;
  flow_pause_reason: FlowPauseReason;
  flow_put_params: FlowPutParams;
  flow_ref: FlowRef;
  flow_remote_check: FlowRemoteCheck;
  flow_report: FlowReport;
  flow_role: FlowRole;
  flow_role_summary: FlowRoleSummary;
  flow_run: FlowRun;
  flow_run_changed: FlowRunChanged;
  flow_run_exec: FlowRunExec;
  flow_run_get_params: FlowRunGetParams;
  flow_run_get_result: FlowRunGetResult;
  flow_run_id_params: FlowRunIdParams;
  flow_run_outcome: FlowRunOutcome;
  flow_run_resume_params: FlowRunResumeParams;
  flow_run_role: FlowRunRole;
  flow_run_status: FlowRunStatus;
  flow_runs_params: FlowRunsParams;
  flow_runs_result: FlowRunsResult;
  flow_start_limits: FlowStartLimits;
  flow_start_params: FlowStartParams;
  flow_start_result: FlowStartResult;
  flow_summary: FlowSummary;
  flow_test: FlowTest;
  flow_today: FlowToday;
  flow_validate_params: FlowValidateParams;
  flow_validate_result: FlowValidateResult;
  flow_value: FlowValue;
  fs_list_params: FsListParams;
  fs_list_result: FsListResult;
  fs_read_encoding: FsReadEncoding;
  fs_read_params: FsReadParams;
  fs_read_result: FsReadResult;
  git_action: GitAction;
  integration_accept_params: IntegrationAcceptParams;
  integration_connection_put_params: IntegrationConnectionPutParams;
  integration_hosted_disable_params: IntegrationHostedDisableParams;
  integration_hosted_enable_params: IntegrationHostedEnableParams;
  integration_id_params: IntegrationIdParams;
  integration_inbox: IntegrationInbox;
  integration_inbox_params: IntegrationInboxParams;
  integration_install_params: IntegrationInstallParams;
  integration_passthrough_preview: IntegrationPassthroughPreview;
  integration_plugin_initialize: IntegrationPluginInitialize;
  integration_plugin_open: IntegrationPluginOpen;
  integration_plugin_opened: IntegrationPluginOpened;
  integration_plugin_poll: IntegrationPluginPoll;
  integration_plugin_poll_result: IntegrationPluginPollResult;
  integration_plugin_send: IntegrationPluginSend;
  integration_plugin_send_result: IntegrationPluginSendResult;
  integration_reply_params: IntegrationReplyParams;
  integration_rule_put_params: IntegrationRulePutParams;
  integration_send_params: IntegrationSendParams;
  integration_set_enabled_params: IntegrationSetEnabledParams;
  integration_status: IntegrationStatus;
  integration_webhook_request: IntegrationWebhookRequest;
  integration_webhook_result: IntegrationWebhookResult;
  job_cancel_params: JobCancelParams;
  job_done: JobDone;
  job_progress: JobProgress;
  job_started: JobStarted;
  judge_effort: JudgeEffort;
  judge_info: JudgeInfo;
  kind: Kind;
  link_block: LinkBlock;
  mirror_ack_params: MirrorAckParams;
  mirror_agent: MirrorAgent;
  mirror_agent_issue: MirrorAgentIssue;
  mirror_attach_params: MirrorAttachParams;
  mirror_attach_result: MirrorAttachResult;
  mirror_call: MirrorCall;
  mirror_call_cancel: MirrorCallCancel;
  mirror_cancel_params: MirrorCancelParams;
  mirror_check: MirrorCheck;
  mirror_check_exit: MirrorCheckExit;
  mirror_check_id_params: MirrorCheckIdParams;
  mirror_check_project: MirrorCheckProject;
  mirror_check_scope: MirrorCheckScope;
  mirror_check_start_params: MirrorCheckStartParams;
  mirror_check_start_result: MirrorCheckStartResult;
  mirror_check_status: MirrorCheckStatus;
  mirror_check_verdict: MirrorCheckVerdict;
  mirror_checks_status: MirrorChecksStatus;
  mirror_content: MirrorContent;
  mirror_context: MirrorContext;
  mirror_decision: MirrorDecision;
  mirror_event: MirrorEvent;
  mirror_event_notice: MirrorEventNotice;
  mirror_link: MirrorLink;
  mirror_link_params: MirrorLinkParams;
  mirror_link_set_params: MirrorLinkSetParams;
  mirror_links_result: MirrorLinksResult;
  mirror_respond_params: MirrorRespondParams;
  mirror_result_params: MirrorResultParams;
  mirror_run_params: MirrorRunParams;
  mirror_scope: MirrorScope;
  mirror_scope_get_params: MirrorScopeGetParams;
  mirror_scope_get_result: MirrorScopeGetResult;
  mirror_scope_set_params: MirrorScopeSetParams;
  mirror_send_params: MirrorSendParams;
  mirror_set_settings_params: MirrorSetSettingsParams;
  mirror_set_settings_result: MirrorSetSettingsResult;
  mirror_settings: MirrorSettings;
  mirror_spawn_params: MirrorSpawnParams;
  mirror_spawn_result: MirrorSpawnResult;
  mirror_status: MirrorStatus;
  mirror_status_changed: Empty;
  mirror_tool_call_params: MirrorToolCallParams;
  mirror_tool_call_result: MirrorToolCallResult;
  mirror_tool_cancel_params: MirrorToolCancelParams;
  mirror_tool_list_params: MirrorToolListParams;
  mirror_tool_list_result: MirrorToolListResult;
  mirror_tool_spec: MirrorToolSpec;
  mirror_turn_id: MirrorTurnId;
  mirror_unlink_params: MirrorUnlinkParams;
  node_audit_params: NodeAuditParams;
  node_audit_result: NodeAuditResult;
  node_config_result: NodeConfigResult;
  node_delete_judge_backend_params: NodeDeleteJudgeBackendParams;
  node_devices_result: NodeDevicesResult;
  node_direct_close_params: NodeDirectCloseParams;
  node_direct_open_result: NodeDirectOpenResult;
  node_doctor_result: NodeDoctorResult;
  node_enroll_approve_params: NodeEnrollApproveParams;
  node_enroll_approve_result: NodeEnrollApproveResult;
  node_enroll_code_result: NodeEnrollCodeResult;
  node_enroll_id_params: NodeEnrollIdParams;
  node_enroll_list_result: NodeEnrollListResult;
  node_enroll_resolved: NodeEnrollResolved;
  node_enroll_status_result: NodeEnrollStatusResult;
  node_get_config_params: NodeGetConfigParams;
  node_info: NodeInfo;
  node_log_level: NodeLogLevel;
  node_logs_params: NodeLogsParams;
  node_logs_result: NodeLogsResult;
  node_mirror_link_code_result: NodeMirrorLinkCodeResult;
  node_pair_begin_params: NodePairBeginParams;
  node_pair_begin_result: NodePairBeginResult;
  node_revoke_device_params: NodeRevokeDeviceParams;
  node_security_event: NodeSecurityEvent;
  node_set_agent_defaults_params: NodeSetAgentDefaultsParams;
  node_set_config_params: NodeSetConfigParams;
  node_set_enroll_enabled_params: NodeSetEnrollEnabledParams;
  node_set_enroll_password_params: NodeSetEnrollPasswordParams;
  node_set_judge_backend_params: NodeSetJudgeBackendParams;
  node_stats: NodeStats;
  node_twin_link_code_result: NodeTwinLinkCodeResult;
  node_update_changed: NodeUpdateChanged;
  node_update_status: NodeUpdateStatus;
  node_worktree_settings: NodeWorktreeSettings;
  notify_body: NotifyBody;
  notify_detail: NotifyDetail;
  owner_confirm: OwnerConfirm;
  owner_confirm_status: OwnerConfirmStatus;
  pair_ack: PairAck;
  permission_list_params: PermissionListParams;
  permission_list_result: PermissionListResult;
  permission_request: PermissionRequest;
  permission_resolved: PermissionResolved;
  permission_respond_params: PermissionRespondParams;
  preview_blocked_port: PreviewBlockedPort;
  preview_body_encoding: PreviewBodyEncoding;
  preview_close_params: PreviewCloseParams;
  preview_detection: PreviewDetection;
  preview_goaway: PreviewGoaway;
  preview_goaway_code: PreviewGoawayCode;
  preview_hello: PreviewHello;
  preview_info: PreviewInfo;
  preview_launch: PreviewLaunch;
  preview_list_result: PreviewListResult;
  preview_open_params: PreviewOpenParams;
  preview_open_result: PreviewOpenResult;
  preview_port: PreviewPort;
  preview_port_source: PreviewPortSource;
  preview_ports_params: PreviewPortsParams;
  preview_ports_result: PreviewPortsResult;
  preview_reject_reason: PreviewRejectReason;
  preview_request_head: PreviewRequestHead;
  preview_reset: PreviewReset;
  preview_reset_code: PreviewResetCode;
  preview_response_head: PreviewResponseHead;
  preview_set_port_allowed_params: PreviewSetPortAllowedParams;
  preview_set_port_allowed_result: PreviewSetPortAllowedResult;
  project: Project;
  project_kind: ProjectKind;
  prompt_segment: PromptSegment;
  prompt_segment_kind: PromptSegmentKind;
  pull_request_info: PullRequestInfo;
  pull_request_state: PullRequestState;
  quota: Quota;
  repeat_state_changed: RepeatStateChanged;
  repeat_state_clear_params: RepeatStateClearParams;
  repeat_state_clear_result: RepeatStateClearResult;
  repeat_state_delete_params: RepeatStateDeleteParams;
  repeat_state_delete_result: RepeatStateDeleteResult;
  repeat_state_entry: RepeatStateEntry;
  repeat_state_get_params: RepeatStateGetParams;
  repeat_state_get_result: RepeatStateGetResult;
  repeat_state_list_params: RepeatStateListParams;
  repeat_state_list_result: RepeatStateListResult;
  repeat_state_set_params: RepeatStateSetParams;
  repeat_state_set_result: RepeatStateSetResult;
  repeat_state_unseen_params: RepeatStateUnseenParams;
  repeat_state_unseen_result: RepeatStateUnseenResult;
  rpc_error: RpcError;
  rpc_message: RpcMessage;
  rule: Rule;
  rule_add_params: RuleAddParams;
  rule_add_source: RuleAddSource;
  rule_add_source_kind: RuleAddSourceKind;
  rule_add_status: RuleAddStatus;
  rule_budget: RuleBudget;
  rule_changed: RuleChanged;
  rule_delete_params: RuleDeleteParams;
  rule_extract_done: RuleExtractDone;
  rule_extract_params: RuleExtractParams;
  rule_extract_result: RuleExtractResult;
  rule_extract_runs_params: RuleExtractRunsParams;
  rule_extract_runs_result: RuleExtractRunsResult;
  rule_list_params: RuleListParams;
  rule_list_result: RuleListResult;
  rule_preview_params: RulePreviewParams;
  rule_preview_result: RulePreviewResult;
  rule_source: RuleSource;
  rule_source_kind: RuleSourceKind;
  rule_status: RuleStatus;
  rule_sync: RuleSync;
  rule_update_params: RuleUpdateParams;
  rules_skipped: RulesSkipped;
  security_event_kind: SecurityEventKind;
  session_archive_params: SessionArchiveParams;
  session_changed: SessionChanged;
  session_create_params: SessionCreateParams;
  session_delete_params: SessionDeleteParams;
  session_diff_params: SessionDiffParams;
  session_diff_result: SessionDiffResult;
  session_event: SessionEvent;
  session_flow_run: SessionFlowRun;
  session_fork_check_params: SessionForkCheckParams;
  session_fork_check_result: SessionForkCheckResult;
  session_fork_params: SessionForkParams;
  session_git_status: SessionGitStatus;
  session_git_status_params: SessionGitStatusParams;
  session_history_params: SessionHistoryParams;
  session_history_result: SessionHistoryResult;
  session_id_params: SessionIdParams;
  session_import_list_params: SessionImportListParams;
  session_import_list_result: SessionImportListResult;
  session_import_params: SessionImportParams;
  session_list_params: SessionListParams;
  session_list_result: SessionListResult;
  session_mark_read_params: SessionMarkReadParams;
  session_promote_params: SessionPromoteParams;
  session_read_file_params: SessionReadFileParams;
  session_rename_params: SessionRenameParams;
  session_rewind_check_params: SessionRewindCheckParams;
  session_rewind_check_result: SessionRewindCheckResult;
  session_rewind_params: SessionRewindParams;
  session_rewind_result: SessionRewindResult;
  session_search_params: SessionSearchParams;
  session_search_result: SessionSearchResult;
  session_send_params: SessionSendParams;
  session_send_result: SessionSendResult;
  session_set_marks_params: SessionSetMarksParams;
  session_set_settings_params: SessionSetSettingsParams;
  session_set_settings_result: SessionSetSettingsResult;
  session_settings: SessionSettings;
  session_summary: SessionSummary;
  session_sync_base_params: SessionSyncBaseParams;
  session_sync_base_result: SessionSyncBaseResult;
  session_task_output_result: SessionTaskOutputResult;
  session_task_params: SessionTaskParams;
  session_watch_params: SessionWatchParams;
  session_workspace: SessionWorkspace;
  session_workspace_mode: SessionWorkspaceMode;
  session_worktree: SessionWorktree;
  sync_outcome: SyncOutcome;
  todo: Todo;
  todo_activity: TodoActivity;
  todo_actor: TodoActor;
  todo_add_params: TodoAddParams;
  todo_changed: TodoChanged;
  todo_cursor: TodoCursor;
  todo_delete_params: TodoDeleteParams;
  todo_dispatch_params: TodoDispatchParams;
  todo_dispatch_preview_params: TodoDispatchPreviewParams;
  todo_dispatch_preview_result: TodoDispatchPreviewResult;
  todo_dispatch_result: TodoDispatchResult;
  todo_event: TodoEvent;
  todo_event_data: TodoEventData;
  todo_event_notice: TodoEventNotice;
  todo_history_params: TodoHistoryParams;
  todo_history_result: TodoHistoryResult;
  todo_id_params: TodoIdParams;
  todo_list_params: TodoListParams;
  todo_list_result: TodoListResult;
  todo_remote: TodoRemote;
  todo_repeat_preview_params: TodoRepeatPreviewParams;
  todo_repeat_preview_result: TodoRepeatPreviewResult;
  todo_source: TodoSource;
  todo_source_kind: TodoSourceKind;
  todo_state: TodoState;
  todo_update_params: TodoUpdateParams;
  trash_entry: TrashEntry;
  twin_answer_params: TwinAnswerParams;
  twin_changed: TwinChanged;
  twin_day_stats: TwinDayStats;
  twin_decision: TwinDecision;
  twin_delete_runs_params: TwinDeleteRunsParams;
  twin_delete_runs_result: TwinDeleteRunsResult;
  twin_dry_run_result: TwinDryRunResult;
  twin_get_params: TwinGetParams;
  twin_get_result: TwinGetResult;
  twin_link: TwinLink;
  twin_link_params: TwinLinkParams;
  twin_links_result: TwinLinksResult;
  twin_peer_agent: TwinPeerAgent;
  twin_peer_status: TwinPeerStatus;
  twin_question: TwinQuestion;
  twin_question_notice: TwinQuestionNotice;
  twin_questions_params: TwinQuestionsParams;
  twin_questions_result: TwinQuestionsResult;
  twin_run: TwinRun;
  twin_run_brief: TwinRunBrief;
  twin_runs_params: TwinRunsParams;
  twin_runs_result: TwinRunsResult;
  twin_scope: TwinScope;
  twin_set_params: TwinSetParams;
  twin_state: TwinState;
  twin_stats_params: TwinStatsParams;
  twin_stats_result: TwinStatsResult;
  twin_today: TwinToday;
  twin_unlink_params: TwinUnlinkParams;
  workspace_branches_params: WorkspaceBranchesParams;
  workspace_branches_result: WorkspaceBranchesResult;
  workspace_browse_params: WorkspaceBrowseParams;
  workspace_browse_result: WorkspaceBrowseResult;
  workspace_changed: WorkspaceChanged;
  workspace_clone_params: WorkspaceCloneParams;
  workspace_create_params: WorkspaceCreateParams;
  workspace_link_params: WorkspaceLinkParams;
  workspace_list_result: WorkspaceListResult;
  workspace_name_params: WorkspaceNameParams;
  workspace_remove_worktree_params: WorkspaceRemoveWorktreeParams;
  workspace_rename_params: WorkspaceRenameParams;
  workspace_root_info: WorkspaceRootInfo;
  workspace_trash_id_params: WorkspaceTrashIdParams;
  workspace_trash_list_result: WorkspaceTrashListResult;
  workspace_worktrees_params: WorkspaceWorktreesParams;
  workspace_worktrees_result: WorkspaceWorktreesResult;
  worktree_disposal: WorktreeDisposal;
  worktree_info: WorktreeInfo;
  worktree_state: WorktreeState;
}
export interface AgentDiagnoseParams {
  id: string;
}
export interface AgentDiagnoseResult {
  /**
   * 结构化：命令来源、daemon PATH、shell、which -a、解析路径、版本、认证、模型数、状态。
   */
  fields: DiagnosticField[];
  id: string;
  /**
   * 人类可读全文（`anycon doctor` 直接打印）。
   */
  text: string;
}
export interface DiagnosticField {
  label: string;
  value: string;
}
/**
 * 项目节点 B 在 agent.list 中标出的镜像源节点。
 */
export interface AgentHost {
  /**
   * 源节点的显示名。
   */
  name: string;
  /**
   * 源节点的设备 id。
   */
  node_id: string;
}
export interface AgentInfo {
  allow_custom_model?: boolean;
  capabilities?: AgentCapabilities;
  /**
   * 经 anycon 发送也能用的斜杠命令。空 = 没有已知的命令（agent 不支持、列表要开会话才拿得到，或旧 daemon）。
   */
  commands?: CommandInfo[];
  /**
   * `claude-stream-json` | `codex-app-server` | `antigravity-acp` | `acp` | `sdk` | `mock`
   */
  driver: string;
  enabled: boolean;
  /**
   * 镜像 agent 所在的源节点；本机 agent 省略。
   */
  host?: AgentHost | null;
  /**
   * adapter id：`claude-code`、`codex`、`antigravity`、`mock`、通用 ACP agent 用自己的名字。
   */
  id: string;
  issue?: AgentIssue | null;
  label: string;
  models?: ModelInfo[];
  modes?: ModeInfo[];
  options?: ConfigOption[];
  path?: string | null;
  probed_at_ms: number;
  status: AgentStatus;
  version?: string | null;
}
export interface AgentCapabilities {
  /**
   * agent **原生**收的附件 mime，如 `image/png`。其它附件（非图片、这里没列出的图片格式）不受它限制：daemon 把它们落到
   * 会话工作目录并在文字里附上路径（ADR-44）。
   */
  attachments?: string[];
  /**
   * 支持每会话 env。
   */
  env: boolean;
  /**
   * 支持以已有 agent 会话为起点分叉。
   */
  fork?: boolean;
  /**
   * 可以发现本机原生会话并续接。
   */
  import?: boolean;
  /**
   * turn 进行中能否插话。
   */
  interject: boolean;
  interrupt: boolean;
  /**
   * 被镜像时这个 agent 有能用的审查器（auto 模式的前提）。旧节点缺省为 false。
   */
  mirror_reviewer?: boolean;
  /**
   * 其他节点可以镜像这个 agent。旧节点缺省为 false。
   */
  mirrorable?: boolean;
  /**
   * 能做一次性调用：不开会话、没有工具，给 `kind = "agent"` 的判断后端用（docs/spec/daemon.md § 25.1）。
   * 旧 daemon 没有这个字段，按 false。
   */
  oneshot?: boolean;
  /**
   * 进程退出后能否续接。
   */
  resume: boolean;
  /**
   * 支持回退原生对话。
   */
  rewind: boolean;
  /**
   * 支持恢复原生文件检查点。
   */
  rewind_files?: boolean;
  structured_output: boolean;
  /**
   * 会话的 `system_prompt_append` 真的会交给 agent（docs/spec/daemon.md § 6.3）。为 false（通用 ACP agent、旧 daemon）时，
   * 决策档案里的规则注入不到它的会话里（§ 23.5）。
   */
  system_prompt?: boolean;
  /**
   * 能单独停下一个后台任务、读后台命令的输出（`session.task_stop` / `session.task_output`）。旧节点缺省为 false。
   */
  task_control?: boolean;
  /**
   * 会不会发 `thinking_delta`。
   */
  thinking_stream: boolean;
  /**
   * `turn_done` 带不带 usage。
   */
  usage: boolean;
}
/**
 * agent 自己的斜杠命令：消息以 `/<name>` 开头、单独发一条时，由 agent 自己执行（docs/spec/daemon.md § 5.2）。
 * 清单取自 agent 自己报的命令表（不是 adapter 内置的）；adapter 去掉和 anycon 自己的控件重复的（换模型、思考等级等）
 * 和对 anycon 没有意义的。
 */
export interface CommandInfo {
  /**
   * 参数的写法提示，如 `<condition>`、`[focus]`。
   */
  argument_hint?: string | null;
  description?: string | null;
  /**
   * 不带前导 `/`，如 `compact`。
   */
  name: string;
}
export interface AgentIssue {
  /**
   * 稳定码，如 `binary_not_found`、`login_required`、`version_too_old`、`probe_timeout`。
   */
  code: string;
  /**
   * 修复建议，通常是一条可复制的命令。
   */
  hint?: string | null;
  message: string;
}
export interface ModelInfo {
  default?: boolean;
  description?: string | null;
  /**
   * 原样传给 agent 的字符串。
   */
  id: string;
  label: string;
  /**
   * 如 `1m`。
   */
  tags?: string[];
  thinking?: ThinkingOptions | null;
}
/**
 * 某个模型支持的思考等级。**挂在模型上**，不同模型不同。
 */
export interface ThinkingOptions {
  default?: string | null;
  options: Choice[];
}
export interface Choice {
  description?: string | null;
  id: string;
  label: string;
}
/**
 * 权限模式。id 是 agent 自己的（Claude Code 的 `acceptEdits`、Codex 的 `workspace`…），不翻译不归一。
 */
export interface ModeInfo {
  default?: boolean;
  description?: string | null;
  id: string;
  label: string;
  risk: ModeRisk;
  /**
   * 无人值守时可以使用；由 agent 自己处理自动审批。
   */
  unattended?: boolean;
}
/**
 * agent 特定的其他选项（Codex fast mode、ACP 自定义 configOptions…）。客户端用通用控件渲染。
 */
export interface ConfigOption {
  choices?: Choice[];
  default?: unknown;
  description?: string | null;
  id: string;
  kind: ConfigOptionKind;
  label: string;
}
export interface AgentListParams {
  /**
   * 等于当前 etag 时返回 `not_modified = true` 且 `agents` 为空。
   */
  if_none_match?: string | null;
  /**
   * 强制重探（含模型列表那一步）。
   */
  refresh?: boolean;
}
export interface AgentListResult {
  agents: AgentInfo[];
  etag: string;
  not_modified?: boolean;
}
/**
 * `agent.usage` 的参数。
 */
export interface AgentUsageParams {
  /**
   * 用户点了「重新检测」：不管手里的数字新不新都重读一次（离上一次读不到 30 秒时仍不重读）。
   */
  refresh?: boolean;
}
/**
 * `agent.usage` 的结果，也是 `agent.usage_changed` 的参数：这个节点上所有知道用量的 agent，整份替换。
 * 还没读到、读不到、不支持的 agent 不在里面。
 */
export interface AgentUsageResult {
  agents: AgentUsage[];
}
/**
 * 一个 agent 登录的账号此刻的用量窗口（docs/spec/daemon.md § 5.8）。
 */
export interface AgentUsage {
  /**
   * `AgentInfo.id`。
   */
  id: string;
  /**
   * 先账号级的、后按模型的，短窗口在前。空 = 读到了，但这个账号没有用量窗口（如 API key 登录）。
   */
  limits?: UsageWindow[];
  /**
   * 最近一次从 agent 得到用量的时间。
   */
  updated_at_ms: number;
}
/**
 * `Usage.limits` 的一项：agent 报的一个用量窗口的占用。数字都来自上游，adapter 不估算。
 */
export interface UsageWindow {
  /**
   * 只对某个模型（或模型系列）计的窗口：它的名字（Claude Code 的 `opus` / `sonnet`，Codex 计量桶的
   * `normalModelSlug`）。缺省 = 账号级的窗口。
   */
  model?: string | null;
  /**
   * 窗口恢复（清零）的时间。上游没给就缺省。
   */
  resets_at_ms?: number | null;
  /**
   * 已用的百分比（四舍五入）。上游报的超过 100 时照报。
   */
  used_percent: number;
  /**
   * 窗口长度（分钟）：300 = 5 小时，10080 = 一周。上游没说就缺省。
   */
  window_minutes?: number | null;
}
/**
 * 消息里的一个附件（ADR-35、ADR-44）：指向 daemon 上已经传完的 blob（图片或任意文件）。客户端从 `blob.put_end` 拿到它、原样放进
 * `session.send` / `session.create`；daemon 以自己记录的元数据为准写进 `user_message` 事件。
 */
export interface AttachmentRef {
  blob_id: string;
  bytes: number;
  height?: number | null;
  mime: string;
  name: string;
  /**
   * 图片像素宽高（daemon 读文件头得出；读不出来、不是图片时省略）。客户端用来在下载前占好位置。
   */
  width?: number | null;
}
/**
 * `blob.get`：按偏移读一段。
 */
export interface BlobGetParams {
  blob_id: string;
  /**
   * 缺省和上限都是 512 KiB。
   */
  max_bytes?: number | null;
  offset?: number;
}
export interface BlobGetResult {
  /**
   * daemon 记录的元数据（和 `user_message.attachments` 里的一致）。
   */
  blob: AttachmentRef;
  /**
   * 标准 base64（带 padding）。
   */
  data: string;
  /**
   * 这一段读到了文件末尾。
   */
  eof: boolean;
  offset: number;
}
export interface BlobIdParams {
  blob_id: string;
}
/**
 * `blob.put_begin`：开始一次上传。
 */
export interface BlobPutBeginParams {
  /**
   * 任意 `type/subtype`：不合法或空的按 `application/octet-stream` 记录（不报错），大小写和 `;` 之后的参数规整掉。
   * 声明为 `image/png` `image/jpeg` `image/gif` `image/webp` 的才校验文件头、读宽高。
   */
  mime: string;
  /**
   * 展示用的文件名（1–255 字节，不能含 `/` `\` 和控制字符）。非图片的存储扩展名取自它（清洗过），落到工作目录时也用它
   * 作文件名；daemon 不用它拼出别的路径。
   */
  name: string;
  /**
   * 不给 = 会话附件。镜像设备必须给，别的设备和本机连接不能给（§ 30.22）。
   */
  purpose?: BlobPurpose | null;
  /**
   * 整个文件的 SHA-256，64 位小写 hex；`put_end` 校验。
   */
  sha256: string;
  /**
   * 总字节数，`1 ..= sessions.max_attachment_bytes`；`purpose = git_bundle` 时是 `1 ..= 64 MiB`。
   */
  size: number;
}
export interface BlobPutBeginResult {
  /**
   * 32 位小写 hex。
   */
  blob_id: string;
  /**
   * 分块字节数（目前 512 KiB）。除最后一块外每块恰好这么大；块数 = `ceil(size / chunk_size)`。
   */
  chunk_size: number;
  /**
   * 这次上传在此之前没有 `put_end` 就作废（已收的分块丢弃）。每收到一块顺延。
   */
  expires_at_ms: number;
}
/**
 * `blob.put_chunk`：一块数据。偏移 = `index * chunk_size`。同一块重发是幂等的。
 */
export interface BlobPutChunkParams {
  blob_id: string;
  /**
   * 标准 base64（带 padding）。解码后的长度必须正好是这一块应有的长度。
   */
  data: string;
  index: number;
}
export interface BrowseEntry {
  /**
   * 不能关联的原因（已经是项目时为空，看 `project`）。
   */
  blocked?: LinkBlock | null;
  /**
   * 目录下有 `.git`。
   */
  git?: boolean;
  /**
   * 能不能关联：不是项目，并且 `blocked` 为空。
   */
  linkable: boolean;
  name: string;
  /**
   * 绝对路径，可以直接传给 `workspace.browse` / `workspace.link`。
   */
  path: string;
  /**
   * 已经是项目（根目录下的或已关联的）时给出项目名。
   */
  project?: string | null;
}
/**
 * 设备自报信息。配对和每次 `auth` 都带。
 */
export interface ClientInfo {
  kind: DeviceKind;
  /**
   * 显示名，如 "mac-mini"、"Chrome · macOS · hub.anycon.ai"。
   */
  name: string;
  /**
   * 仅 web：访问 hub 的 origin，用于区分局域网 / 公网两份设备。
   */
  origin?: string | null;
  /**
   * 如 "macos-aarch64"、"linux-x86_64"、"browser"。
   */
  platform: string;
  /**
   * 客户端版本。
   */
  version: string;
}
/**
 * `node.set_config` 的一项改动。
 */
export interface ConfigChange {
  key: string;
  /**
   * 新值，JSON 类型要和该键的 `kind` 一致（布尔、整数、字符串）。
   */
  value: unknown;
}
/**
 * `node.get_config` 的一项：一个可以远程查看的配置键。
 */
export interface ConfigItem {
  editable: ConfigEditable;
  /**
   * 被 `ANYCON_*` 环境变量覆盖（`log.level` 还包括 `ANYCON_LOG` / `RUST_LOG`）。为真时 `editable` 一定是 `no`。
   */
  env_override?: boolean;
  /**
   * 点分隔的键，和 `config.toml` 一致（`sessions.max_concurrent`）。
   */
  key: string;
  kind: ConfigValueKind;
  /**
   * 取值上限：`int` 是数值，`duration` 是毫秒，`text` 是字符数，`list` 是条目数。
   */
  max?: number | null;
  /**
   * 取值下限：`int` 是数值，`duration` 是毫秒，`text` 不用。
   */
  min?: number | null;
  /**
   * `kind = enum` 时允许的取值。
   */
  options?: string[];
  /**
   * 当前生效的值（默认值 → 文件 → 环境变量合并后的结果）：布尔、整数或字符串，类型见 `kind`。
   */
  value: unknown;
}
export interface Quota {
  connections: number;
  connections_max?: number | null;
  daemons: number;
  daemons_max?: number | null;
  devices: number;
  devices_max?: number | null;
}
export interface DiffFile {
  additions: number;
  binary?: boolean;
  deletions: number;
  /**
   * 改名前的路径（`status = renamed`）。
   */
  old_path?: string | null;
  /**
   * 只在请求带 `path` 时给：这个文件的 unified diff（含 `diff --git` 头），最多 256 KiB。
   */
  patch?: string | null;
  /**
   * `patch` 被截断了。
   */
  patch_truncated?: boolean;
  /**
   * 仓库内的相对路径（`/` 分隔）。
   */
  path: string;
  status: DiffFileStatus;
  /**
   * 未跟踪的新文件（`status = added`）。
   */
  untracked?: boolean;
}
/**
 * 空参数 / 空结果。
 */
export interface Empty {}
/**
 * 新设备自报的提示信息。**未经认证**（hub 能改），只用于批准界面；认证过的 `ClientInfo` 以 XXpsk3 第 3 条为准。
 */
export interface EnrollHint {
  kind: DeviceKind;
  name: string;
  platform: string;
}
/**
 * 一条进行中的接入（`node.enroll_list` 的元素、`node.enroll_requested` 的参数）。
 */
export interface EnrollInfo {
  approval?: boolean;
  created_at_ms: number;
  enroll_id: string;
  expires_at_ms: number;
  /**
   * 新设备自报，未经认证。还没收到 `hello` 时为空。
   */
  hint?: EnrollHint | null;
  /**
   * 还没收到 `hello` 时为空。
   */
  method?: EnrollMethod | null;
  status: EnrollSessionStatus;
}
export interface EnrollPasswordStatus {
  /**
   * 连续失败次数。
   */
  failures: number;
  /**
   * 退避中：还要等多久才接受下一次尝试。
   */
  retry_after_ms?: number | null;
  /**
   * 是否设了口令。
   */
  set: boolean;
  set_at_ms?: number | null;
  /**
   * 设置者：设备 id，本机 CLI 设置的是 `"local"`。
   */
  set_by?: string | null;
  state: EnrollPasswordState;
  /**
   * 口令是在节点本机设的（`anycon passwd`），所以可以当主人确认（`node.set_config` 的放宽类改动）。
   * 远程设的口令是 `false`；没有口令、旧 daemon 也读作 `false`。
   */
  trusted?: boolean;
}
/**
 * 按 category 归一化的渲染字段。全部可选；`input` 仍原样保留。
 */
export interface ToolCallDetail {
  command?: string | null;
  cwd?: string | null;
  description?: string | null;
  edit_kind?: EditKind | null;
  path?: string | null;
  query?: string | null;
  server?: string | null;
  tool?: string | null;
  url?: string | null;
}
export interface ToolResultDetail {
  /**
   * 调用已经返回，但它启动的工作还在后台跑（后台子 agent）。结束时同一个 `id` 会再来一条
   * `tool_result`（不带这个标记），取代这一条。
   */
  background?: boolean | null;
  exit_code?: number | null;
  /**
   * 这次调用的流式 `tool_output_delta` 累计超过上限、后续 delta 没有转发；最终 `output` 仍是
   * 头尾截断的完整输出。
   */
  live_output_truncated?: boolean | null;
  match_count?: number | null;
  /**
   * daemon 对 `output` 做头尾截断时丢掉的字节数（spec/daemon.md § 12）；没截断就缺省。
   */
  output_truncated_bytes?: number | null;
  /**
   * 子 agent 结束时 agent 报的它一共用掉的 token（`category = subagent`；agent 不报就缺省）。
   * 主 agent 的 `turn_done.usage` 不含这部分。
   */
  total_tokens?: number | null;
  unified_diff?: string | null;
}
export interface PlanEntry {
  content: string;
  status: PlanStatus;
}
export interface PermissionDetail {
  /**
   * kind = mode_change：目标模式 id。
   */
  mode?: string | null;
  /**
   * kind = question
   */
  questions?: Question[];
  /**
   * kind = plan：计划全文（Markdown）。kind = other：说明。
   */
  text?: string | null;
  /**
   * kind = tool
   */
  tool?: ToolPermissionDetail | null;
  /**
   * kind = other：要用户在浏览器里打开的链接（MCP server 的 URL 模式 elicitation）。只会是 `http` / `https`；
   * 客户端只对这两种协议提供「打开」入口，并且显示完整 URL。
   */
  url?: string | null;
}
export interface Question {
  choices?: QuestionChoice[];
  free_text?: boolean;
  id: string;
  multi?: boolean;
  /**
   * 可以不答：客户端允许留空提交，答复里就没有这一题的答案。默认 `false`（必答），
   * 所以 AskUserQuestion 这类每题都要答的行为不变；MCP elicitation 表单里 schema 没列进 `required` 的字段是 `true`。
   */
  optional?: boolean;
  text: string;
}
export interface QuestionChoice {
  id: string;
  label: string;
}
/**
 * `kind = tool` 的详情：和 `tool_call` 同一套字段。
 */
export interface ToolPermissionDetail {
  category: ToolCategory;
  cwd?: string | null;
  detail?: ToolCallDetail | null;
  input?: unknown;
  tool: string;
}
export interface PermissionOption {
  /**
   * adapter 定义；Claude Code 固定 `allow` / `allow_session` / `deny`，ACP 透传 optionId。
   */
  id: string;
  kind: PermissionOptionKind;
  label: string;
  /**
   * 可附一句话给 agent（通常 reject 类）。
   */
  needs_message?: boolean;
}
export interface Usage {
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  /**
   * turn 结束时上下文已经占用的 token：最近一次模型请求的输入 + 缓存读写。和 `input_tokens` 等
   * 累计用量不同，它是「此刻窗口里有多少」，客户端拿它和 `context_window` 算占用比例。agent 不报就缺省。
   */
  context_tokens?: number | null;
  /**
   * 模型的上下文窗口大小（token）。agent 不报就缺省。
   */
  context_window?: number | null;
  cost_usd?: number | null;
  duration_ms: number;
  input_tokens?: number | null;
  /**
   * turn 结束时 agent 报过的账号用量窗口（套餐的 5 小时窗口、周窗口…），先账号级后按模型的、短窗口在前。
   * 这是账号的状态，不是这个会话的：同一个账号的其它会话也在消耗它。agent 不报就为空。
   */
  limits?: UsageWindow[];
  model?: string | null;
  output_tokens?: number | null;
}
/**
 * 会话设置。`session.create` 和 `session.set_settings` 都收它；值来自 `AgentInfo`。
 */
export interface SessionSettings {
  env?: {
    [k: string]: string;
  };
  max_budget_usd?: number | null;
  max_turns?: number | null;
  /**
   * `AgentInfo.modes[].id`。
   */
  mode?: string | null;
  model?: string | null;
  /**
   * `AgentInfo.options[]` 里的，按 id。
   */
  options?: {
    [k: string]: unknown;
  };
  system_prompt_append?: string | null;
  /**
   * 所选模型的 `thinking.options[].id`。
   */
  thinking?: string | null;
}
/**
 * workflow 里的一个 agent。
 */
export interface TaskAgent {
  /**
   * 第几次尝试（重试过才有）。
   */
  attempt?: number | null;
  /**
   * 结果来自缓存，没有真的运行。
   */
  cached?: boolean | null;
  duration_ms?: number | null;
  /**
   * `state = failed` 时的错误信息。
   */
  error?: string | null;
  /**
   * 在 workflow 里的序号，同一个任务内唯一。
   */
  index: number;
  label: string;
  /**
   * 最近一次调用的工具名。
   */
  last_tool?: string | null;
  model?: string | null;
  /**
   * 所属阶段的 `TaskPhase.index`。
   */
  phase_index?: number | null;
  state: TaskAgentState;
  tokens?: number | null;
  tool_calls?: number | null;
}
/**
 * workflow 的一个阶段。
 */
export interface TaskPhase {
  index: number;
  title: string;
}
/**
 * 任务的用量。每个字段 agent 不报就缺省。
 */
export interface TaskUsage {
  duration_ms?: number | null;
  tool_calls?: number | null;
  total_tokens?: number | null;
}
/**
 * 一份流程定义（§ 30.2）。
 */
export interface Flow {
  /**
   * 从上到下顺序执行，至少一个。
   */
  body: FlowNode[];
  /**
   * daemon 算的（§ 30.3），请求里带了也忽略。
   */
  bounds?: FlowBounds;
  /**
   * 内置模板，只读（§ 30.4）。
   */
  builtin?: boolean;
  created_ms?: number;
  /**
   * daemon 读出一份已保存的流程时算的校验错误；请求里带了也忽略。非空表示这个版本的 daemon 没法按现在存的样子运行它
   * （例如存它的是更新版本，里面有这个版本不认识的步骤）。空时不出现。
   */
  errors?: FlowIssue[];
  /**
   * 定义的格式版本，目前只有 [`FLOW_FORMAT`]。
   */
  format: number;
  /**
   * 人保存的：客户端生成的小写带连字符 UUID；内置模板：`builtin:<名字>`。只做校验的请求里可以不带。
   */
  id?: string;
  /**
   * 单行，1–80 个码点。
   */
  name: string;
  /**
   * 角色表：1–8 个，name 匹配 `[a-z0-9_]{1,32}`。
   */
  roles: {
    [k: string]: FlowRole;
  };
  updated_ms?: number;
  /**
   * daemon 算的校验警告，空时不出现。
   */
  warnings?: FlowIssue[];
}
/**
 * `agent` 步骤引用的一个上游输出（§ 30.2 `FlowInput`）。
 */
export interface FlowInput {
  /**
   * 消息里这一段的标题，1–60 个码点；缺省用被引用步骤的 title，再没有用它的 id。
   */
  label?: string | null;
  ref: FlowRef;
}
/**
 * 某一步的某个输出字段（§ 30.2 `FlowRef`）。
 */
export interface FlowRef {
  field: string;
  step: string;
}
/**
 * 提问时供人选择的一个选项（§ 30.9）。
 */
export interface FlowOption {
  label?: string | null;
  value: string;
}
/**
 * 分支不占执行位置，体可以为空（§ 30.17）。
 */
export interface FlowBranch {
  body?: FlowNode[];
  title?: string | null;
  when: FlowCond;
}
/**
 * `loop.until` 的条件：`all` 里 1–4 个比较全部成立才成立（§ 30.2）。
 */
export interface FlowCond {
  all: FlowTest[];
}
/**
 * 条件里的一个比较。
 */
export interface FlowTest {
  op: FlowOp;
  ref: FlowRef;
  value: FlowValue;
}
/**
 * 并行构件的一个分支，不改变所属块（§ 30.21）。
 */
export interface FlowLaneBody {
  /**
   * 分支里的步骤和构件，不能为空。
   */
  body: FlowNode[];
  /**
   * 单行标题，1–80 个码点。
   */
  title?: string | null;
}
/**
 * 合并冲突时派发的 agent 步骤（§ 30.21）。
 */
export interface FlowResolve {
  /**
   * 固定提示，最多 8192 字节；只有空白等于没写。
   */
  prompt?: string | null;
  /**
   * 一次合并里最多自动重试几次，0–3。
   */
  retries?: number;
  /**
   * 已声明的角色名。
   */
  role: string;
}
/**
 * 最坏情形的上界（§ 30.3）。
 */
export interface FlowBounds {
  /**
   * 最坏派发次数。
   */
  max_dispatches: number;
  /**
   * 判断步骤最多调用后端的次数，旧节点不提供。
   */
  max_judge_calls?: number;
  /**
   * 同时执行的上限；没有并行的构件时恒为 1。
   */
  max_parallel: number;
}
/**
 * 校验出的一个问题（§ 30.3）。`node` 是出问题的步骤或构件的 `id`（整份定义的问题没有）。
 */
export interface FlowIssue {
  code: FlowIssueCode;
  /**
   * 出问题的字段，如 `roles.coder.label`、`inputs[0].ref`。
   */
  field?: string | null;
  node?: string | null;
}
/**
 * 一个角色（§ 30.2 `FlowRole`）。所有字段都可省。
 */
export interface FlowRole {
  /**
   * agent id。
   */
  agent?: string | null;
  /**
   * 另一个角色的 name：没指定 agent 时，尽量选和它不同的。
   */
  differ_from?: string | null;
  /**
   * 显示用，1–40 个码点。
   */
  label?: string | null;
  /**
   * 权限模式；不能是危险模式。
   */
  mode?: string | null;
  model?: string | null;
  /**
   * 不推送（§ 30.6）。
   */
  no_push?: boolean | null;
  thinking?: string | null;
}
/**
 * 一次执行外面的一层：一个 `loop` 的轮次或一个 `map` 的条目序号（§ 30.5 `FlowExec.at`）。
 */
export interface FlowAt {
  /**
   * 从 1 起。
   */
  index: number;
  /**
   * `loop` 或 `map` 的 id。
   */
  node: string;
}
/**
 * `flow.changed` 通知：保存或删除之后发给所有在线客户端。
 */
export interface FlowChanged {
  deleted: boolean;
  /**
   * 删除时没有。
   */
  flow?: FlowSummary | null;
  id: string;
}
/**
 * `flow.list` 的一项（docs/spec/daemon.md § 30.12）：`Flow` 去掉 `body`，`roles` 只留各角色的 `label`。
 */
export interface FlowSummary {
  bounds: FlowBounds;
  builtin: boolean;
  created_ms: number;
  /**
   * daemon 读出一份已保存的流程时算的校验错误；请求里带了也忽略。非空表示这个版本的 daemon 没法按现在存的样子运行它
   * （例如存它的是更新版本，里面有这个版本不认识的步骤）。空时不出现。
   */
  errors?: FlowIssue[];
  format: number;
  id: string;
  name: string;
  roles: {
    [k: string]: FlowRoleSummary;
  };
  updated_ms: number;
  /**
   * 校验警告，空时不出现。
   */
  warnings?: FlowIssue[];
}
/**
 * 角色在列表里的摘要：只留显示用的 `label`。
 */
export interface FlowRoleSummary {
  label?: string | null;
}
export interface FlowChecksParams {
  project?: string | null;
}
export interface FlowChecksResult {
  checks: FlowCheck[];
}
/**
 * 本机按项目定义的检查命令（§ 30.18），命令行不进日志或审计。
 */
export interface FlowCheck {
  command: string[];
  name: string;
  project: string;
  timeout_ms: number;
  updated_ms: number;
}
/**
 * 节点上流程的设置（§ 30.10）。
 */
export interface FlowConfig {
  /**
   * 每个本地日所有运行合计最多派发几次，1–1000。
   */
  daily_dispatches: number;
  /**
   * 所有运行合计同时最多几个会话在跑。
   */
  max_sessions: number;
  /**
   * 整体暂停：不能开始新的运行，所有运行都不启动新的一步。
   */
  paused: boolean;
}
/**
 * `flow.config_changed` 通知。
 */
export interface FlowConfigChanged {
  config: FlowConfig;
}
/**
 * `flow.config_get` / `flow.config_set` 的结果。
 */
export interface FlowConfigGetResult {
  /**
   * 现在有几个运行的会话在跑。
   */
  active_sessions: number;
  config: FlowConfig;
  today: FlowToday;
}
/**
 * 今天（本地日）已经派发的次数。
 */
export interface FlowToday {
  dispatches: number;
}
/**
 * `flow.config_set` 的参数：只写给了的键。
 */
export interface FlowConfigSetParams {
  daily_dispatches?: number | null;
  max_sessions?: number | null;
  paused?: boolean | null;
}
/**
 * 起草流程，不保存（§ 30.20）。
 */
export interface FlowDraftParams {
  description: string;
  project?: string | null;
}
export interface FlowDraftResult {
  bounds?: FlowBounds | null;
  error?: JudgeError | null;
  errors: FlowIssue[];
  flow?: Flow | null;
  warnings: FlowIssue[];
}
export interface JudgeError {
  code: JudgeErrorCode;
  status?: number | null;
}
/**
 * 一步的一次执行（§ 30.5）。
 *
 * `at` 按从外到内列出它外面各层 `loop` 的轮次和 `map` 的条目序号，都从 1 起；不在任何 `loop` / `map` 里时是空数组，
 * 但仍然序列化。`outputs`、`report`、`draft` 是 agent 写的内容：不进日志、不进审计，客户端按不可信内容渲染。
 */
export interface FlowExec {
  at: FlowAt[];
  /**
   * 从 1 起；同一个位置每重来一次加 1。
   */
  attempt: number;
  /**
   * 选中的分支，从 1 起；0 表示没有条件成立。
   */
  branch?: number | null;
  /**
   * `gate` 被谁答复。
   */
  decided_by?: TodoActor | null;
  /**
   * `review` 的 `gate` 等人时：`of` 指的那份列表，供人修改。
   */
  draft?: unknown[] | null;
  /**
   * `status = failed` 时。
   */
  error?: FlowExecError | null;
  finished_ms?: number | null;
  /**
   * 步骤开始时运行分支上的提交。
   */
  input_sha?: string | null;
  /**
   * 所在车道的编号；运行自己的 worktree 没有编号。
   */
  lane?: number | null;
  /**
   * 合并的执行才有的记录。
   */
  merge?: FlowMerge | null;
  /**
   * 步骤的 id。
   */
  node: string;
  /**
   * 步骤结束、提交之后的提交。
   */
  output_sha?: string | null;
  /**
   * 校验过的声明输出；`review` 的 `gate` 是 `{ approved: [...] }`。
   */
  outputs?: {
    [k: string]: unknown;
  };
  /**
   * 在别的节点上执行的 `check`：那个节点的 id（§ 30.22）；本机执行的没有。
   */
  remote_node?: string | null;
  report?: FlowReport | null;
  /**
   * 这次运行内从 1 递增。
   */
  seq: number;
  /**
   * 会话建出来之后才有。
   */
  session_id?: string | null;
  started_ms: number;
  status: FlowExecStatus;
}
/**
 * 谁做了这件事（审计里的「发起者」，不含会话内容）。
 */
export interface TodoActor {
  device_id?: string | null;
  /**
   * Twin 动作的请求方（local 或设备 id）。
   */
  id?: string | null;
  kind: TodoSourceKind;
  /**
   * 这件事是这个会话里的 agent 替人做的（docs/spec/daemon.md § 22.9）：`kind` / `device_id` 是开那一轮的人，
   * 不是 agent。旧 daemon 没有这个字段。
   */
  session_id?: string | null;
}
/**
 * 执行失败的原因（§ 30.5）。
 */
export interface FlowExecError {
  code: string;
}
/**
 * 一条车道的合并记录（§ 30.21）。
 */
export interface FlowMerge {
  /**
   * 冲突路径，按内容对待，不进入日志或审计。
   */
  conflicts?: string[];
  /**
   * 这次合并的完成方式。
   */
  how?: FlowMergeHow | null;
  /**
   * 分支或条目的序号，从 1 起。
   */
  index: number;
  /**
   * 被合并的车道编号。
   */
  lane: number;
}
/**
 * agent 最后一段话的开头（§ 30.5）。agent 写的内容：不进日志、不进审计，客户端按不可信内容渲染。
 */
export interface FlowReport {
  /**
   * ≤ 4 KiB。
   */
  text: string;
  truncated: boolean;
}
/**
 * 答复正在等人的 gate（§ 30.9）。
 */
export interface FlowGateAnswerParams {
  answer?: string | null;
  approved?: unknown[] | null;
  choice?: string | null;
  decision: FlowGateDecision;
  run_id: string;
  seq: number;
}
/**
 * `FlowRun.gate`：`status = waiting` 时有（§ 30.9）。
 */
export interface FlowGateWait {
  form: FlowGateForm;
  node: string;
  /**
   * 那条 `waiting` 执行的 `seq`。
   */
  seq: number;
}
/**
 * `flow.get` / `flow.delete` 的参数。
 */
export interface FlowIdParams {
  id: string;
}
/**
 * 运行的上限，只由人在开始和恢复时给（§ 30.10）。
 */
export interface FlowLimits {
  /**
   * 过了这个时间不再启动新的一步。
   */
  deadline_ms?: number | null;
  /**
   * 这次运行总共能派发几次。
   */
  max_dispatches: number;
}
/**
 * `flow.list` 的结果：内置模板在前，人保存的按 `updated_ms` 从新到旧。
 */
export interface FlowListResult {
  flows: FlowSummary[];
}
/**
 * `FlowRun.pause`：`status = paused` 时有（§ 30.10）。
 */
export interface FlowPause {
  /**
   * 附加信息，如最近一次的错误码。
   */
  detail?: string | null;
  /**
   * 相关的步骤。
   */
  node?: string | null;
  reason: FlowPauseReason;
  /**
   * 到这个时间自动恢复（限额）。
   */
  resume_at_ms?: number | null;
  /**
   * 相关的执行。
   */
  seq?: number | null;
}
/**
 * `flow.put` 的参数：按 `flow.id` 新建或整份替换。给了 `if_updated_ms` 时，只在它正是现在的 `updated_ms` 时才写。
 */
export interface FlowPutParams {
  flow: Flow;
  if_updated_ms?: number | null;
}
/**
 * 一个 `check` 步骤放在哪个节点、那个节点的哪个项目上执行（§ 30.22）。
 */
export interface FlowRemoteCheck {
  /**
   * 执行检查的节点，必须是一条镜像连接的对端。
   */
  node: string;
  /**
   * 那个节点上的项目名。
   */
  project: string;
}
/**
 * 一次流程运行（§ 30.5）。
 */
export interface FlowRun {
  /**
   * 放到别的节点上执行的 `check` 步骤，按步骤 id（§ 30.22）；开始时定下，之后不变。没列出的在本机执行。
   */
  checks?: {
    [k: string]: FlowRemoteCheck;
  };
  /**
   * 已经派发了几次。
   */
  dispatches: number;
  finished_ms?: number | null;
  /**
   * 开始时用的流程；之后这个流程被改、被删都不影响这次运行。
   */
  flow_id: string;
  flow_name: string;
  gate?: FlowGateWait | null;
  hold?: FlowHold | null;
  /**
   * 小写带连字符的 UUID。
   */
  id: string;
  /**
   * 还没合并或放弃的车道，按编号排序。
   */
  lanes?: FlowLane[];
  /**
   * 最新一条 `FlowExec` 的 `seq`。
   */
  last_seq: number;
  limits: FlowLimits;
  pause?: FlowPause | null;
  project: string;
  /**
   * 返工运行（§ 30.6「返工」）才有。要改什么的原话不在这里，见 [`FlowRunGetResult::rework_note`]。
   */
  rework?: FlowRework | null;
  /**
   * 开始时解析好的角色。
   */
  roles: {
    [k: string]: FlowRunRole;
  };
  started_by: TodoActor;
  started_ms: number;
  status: FlowRunStatus;
  todo_id: string;
  /**
   * 建好之前没有。
   */
  worktree?: SessionWorktree | null;
}
/**
 * 尚未合并的并行车道（§ 30.21）。
 */
export interface FlowLane {
  /**
   * 位置，同合并执行的位置。
   */
  at: FlowAt[];
  /**
   * 从上一层分叉时的提交。
   */
  fork_sha: string;
  /**
   * 此刻没有继续执行的原因，算出来的、不存储。
   */
  hold?: FlowHold | null;
  /**
   * 分支或条目的序号，从 1 起。
   */
  index: number;
  /**
   * 运行内从 1 起的车道编号。
   */
  no: number;
  /**
   * 所属 parallel 或 map 的标识符。
   */
  node: string;
  /**
   * 上一层车道编号；运行自己的 worktree 没有编号。
   */
  parent?: number | null;
  /**
   * 此刻的执行或合并状态。
   */
  status: FlowLaneStatus;
  /**
   * 车道的工作区，建好之后才有。
   */
  worktree?: SessionWorktree | null;
}
/**
 * 会话所在的 worktree。
 */
export interface SessionWorktree {
  /**
   * base 的展示名：分支 / 远端跟踪分支 / 标签写法是短名字（`main`、`origin/main`、`v1.0`），
   * 其他写法（`HEAD`、`HEAD~1`…）是解析出的提交的前 12 位。daemon 内部按规范化的引用名或完整 SHA 计算。
   */
  base: string;
  /**
   * 创建时 base 解析到的提交。
   */
  base_sha: string;
  /**
   * 如 `anycon/fix-login`。
   */
  branch: string;
  /**
   * `WorktreeInfo.id`。
   */
  id: string;
  /**
   * 相对项目目录的路径，如 `.anycon/worktrees/fix-login`。
   */
  path: string;
  state: WorktreeState;
}
/**
 * 一次返工运行从哪里来（§ 30.5）。
 */
export interface FlowRework {
  /**
   * 整件工作的比较起点：较早那次运行自己也是返工时沿用它的 `origin_sha`，否则是它开始时的提交。
   */
  origin_sha: string;
  /**
   * 对哪一次已经结束的运行的交付提出修改。
   */
  run_id: string;
  /**
   * 人看过的那个交付提交：这次运行的分支从它开始。
   */
  sha: string;
}
/**
 * 开始时解析好的角色（§ 30.5 `FlowRun.roles`）。
 */
export interface FlowRunRole {
  agent: string;
  mode: string;
  model?: string | null;
  no_push: boolean;
  thinking?: string | null;
}
/**
 * `flow.run_changed` 通知：运行的状态、暂停原因、`gate`、`hold`、`dispatches`、`worktree` 变了。
 */
export interface FlowRunChanged {
  run: FlowRun;
}
/**
 * `flow.run_exec` 通知（§ 30.12）：一次运行多了一条执行，或者一条执行变了（开了会话、结束了、`gate` 被答复）。
 * `exec` 是这条执行此刻的全部内容，客户端按 `(run_id, exec.seq)` 整条替换。和 `flow.run_changed` 一样发给所有在线客户端，
 * Twin 设备收不到。`exec` 的 `outputs`、`report`、`draft` 是 agent 写的内容，客户端按不可信内容渲染。
 */
export interface FlowRunExec {
  exec: FlowExec;
  run_id: string;
}
/**
 * `flow.run_get` 的参数。
 */
export interface FlowRunGetParams {
  /**
   * 只给 `seq` 大于它的执行。
   */
  after_seq?: number | null;
  id: string;
}
/**
 * `flow.run_get` 的结果：`flow` 是开始时的快照（`id`、`name` 取自运行，时间戳为 0），`execs` 按 `seq` 升序，一页最多 200 条、1 MiB。
 */
export interface FlowRunGetResult {
  execs: FlowExec[];
  flow: Flow;
  /**
   * 开始时清单项的标题和正文。没有记下它的运行（旧版本开始的）不带。
   */
  goal?: FlowGoal | null;
  has_more: boolean;
  /**
   * 返工运行里人写的要改什么（§ 30.6「返工」）。和 `goal` 一样不放在 [`FlowRun`] 里；别的运行不带。
   */
  rework_note?: string | null;
  run: FlowRun;
}
/**
 * 运行开始时清单项的标题和正文：这次运行里读清单项文字的地方都用它（§ 30.6）。
 */
export interface FlowGoal {
  body: string;
  title: string;
}
/**
 * `flow.run_cancel` 等按运行 id 操作的方法的参数。
 */
export interface FlowRunIdParams {
  id: string;
}
/**
 * 恢复一次暂停的运行（§ 30.10）。
 */
export interface FlowRunResumeParams {
  clear?: FlowClearLimit[];
  id: string;
  limits?: FlowStartLimits | null;
  loop?: FlowLoopDecision | null;
  /**
   * 合并冲突暂停时的恢复选择。
   */
  merge?: FlowResumeMerge | null;
}
/**
 * 开始和恢复运行时给出的上限（§ 30.10）：恢复时省略的字段保持原值。
 */
export interface FlowStartLimits {
  /**
   * 必须在未来。
   */
  deadline_ms?: number | null;
  /**
   * 开始时缺省是流程的 `bounds.max_dispatches`，取值 1–10000。
   */
  max_dispatches?: number | null;
}
/**
 * 恢复合并冲突的参数（§ 30.21）。
 */
export interface FlowResumeMerge {
  /**
   * 要进行的恢复动作。
   */
  action: FlowMergeAction;
  /**
   * 解决冲突的角色；缺省用构件的 resolve.role。
   */
  role?: string | null;
}
/**
 * `flow.runs` 的参数：按 `started_ms` 从新到旧。
 */
export interface FlowRunsParams {
  /**
   * 只给没结束的（`running` / `waiting` / `paused`）。
   */
  active_only?: boolean;
  /**
   * 只给 `started_ms` 早于它的。
   */
  before_ms?: number | null;
  /**
   * 缺省 50，上限 200。
   */
  limit?: number | null;
  todo_id?: string | null;
}
/**
 * `flow.runs` 的结果。
 */
export interface FlowRunsResult {
  has_more: boolean;
  runs: FlowRun[];
}
/**
 * `flow.start` 的参数（§ 30.6）。
 */
export interface FlowStartParams {
  /**
   * worktree 的基线，缺省和校验同 `session.create`。
   */
  base?: string | null;
  /**
   * 把哪些 `check` 步骤放到别的节点上执行，按步骤 id（§ 30.22）。节点公布 `capabilities.flow_remote_check` 时才有用。
   */
  checks?: {
    [k: string]: FlowRemoteCheck;
  };
  /**
   * 一份人保存的流程的 id，或 `builtin:` 开头的内置模板。
   */
  flow_id: string;
  limits?: FlowStartLimits | null;
  /**
   * 这次运行是哪个会话里的 agent 替用户开始的，含义和检查同 `todo.dispatch` 的 `origin_session`
   * （docs/spec/daemon.md § 22.9）。anycon 拉起的 agent 里运行的 `anycon flow run` 总是带。
   */
  origin_session?: string | null;
  /**
   * 缺省用这一项的项目。
   */
  project?: string | null;
  /**
   * 对一次已经结束的运行的交付提出修改：开一次新的运行，分支从那次交付的提交开始。和 `base` 不能同时给。
   * 节点公布 `capabilities.flow_rework` 时才认，旧节点会忽略它、当作普通的开始，所以客户端按能力位才提供。
   */
  rework?: FlowReworkStart | null;
  /**
   * 按角色名覆盖流程里写的角色设置。
   */
  roles?: {
    [k: string]: FlowRole;
  };
  /**
   * 调用方可以给：按它幂等。缺省由 daemon 生成。
   */
  run_id?: string | null;
  todo_id: string;
}
/**
 * `flow.start` 的 `rework`（§ 30.6「返工」）。
 */
export interface FlowReworkStart {
  /**
   * 要改什么：去掉首尾空白后非空，不超过 4 KiB。原样存下来，随总目标发给 agent。
   */
  note: string;
  /**
   * 同一项上已经 `done` 的运行。
   */
  run_id: string;
  /**
   * 人看过的交付提交，40 或 64 位十六进制。
   */
  sha: string;
}
/**
 * `flow.start` 的结果。
 */
export interface FlowStartResult {
  run: FlowRun;
  todo: Todo;
}
export interface Todo {
  /**
   * 派出的会话现在的情况，daemon 每次返回这一项时按会话此刻的状态算出来（docs/spec/daemon.md § 22.3）：不存储、不动
   * `updated_ms`、不进审计。已关闭（`done` / `dropped`）或者没有派发过的项没有这个字段。`state` 只由人设置。
   */
  activity?: TodoActivity | null;
  /**
   * Markdown，≤ 16 KiB，可以是空串。
   */
  body: string;
  /**
   * 进入 `done` / `dropped` 的时间；重新打开时清掉。
   */
  closed_ms?: number | null;
  created_ms: number;
  /**
   * 想在什么时候之前处理；只用于显示和排序。
   */
  due_ms?: number | null;
  handler?: TodoHandler & string;
  /**
   * 客户端生成的 UUID；`todo.add` 按它幂等。
   */
  id: string;
  /**
   * 项目名；不校验项目存在，项目改名 / 删除后原样保留。
   */
  project?: string | null;
  /**
   * 这一项派到别的节点的远程项（docs/spec/daemon.md § 27.4），只追加；没有时缺省为空。由 Twin 连接的 A 侧写。
   */
  remote?: TodoRemote[];
  /**
   * 周期规则。带它的项是模板：不进分拣、不能派发，到点由 daemon 复制出新的一项（`source.kind = repeat`）；只由人设置。
   */
  repeat?: TodoRepeat | null;
  /**
   * 这一项上开始过的流程运行的 id（`flow.start`，docs/spec/daemon.md § 30.11），按先后，最多 20 个。旧 daemon 没有这个字段，按空读。
   * 运行派出的会话不进 `sessions`。
   */
  runs?: string[];
  /**
   * 这一项派出的会话（`todo.dispatch`，docs/spec/daemon.md § 22.3），按派发的先后，最多 20 个。会话被删除后关联留着。
   */
  sessions?: string[];
  source: TodoSource;
  state: TodoState;
  /**
   * 单行，1–200 字符（去掉首尾空白之后）。
   */
  title: string;
  /**
   * agent 记的、还没有人收下的项。
   */
  unreviewed: boolean;
  updated_ms: number;
}
/**
 * 这一项在另一个节点上对应的项（`Todo.remote`）。
 */
export interface TodoRemote {
  /**
   * 那个节点的 id。
   */
  node_id: string;
  /**
   * 那个节点上的项 id。
   */
  todo_id: string;
}
/**
 * 周期项的规则：按节点的本地时区，每次到点复制出一项新的（docs/spec/daemon.md § 26.9）。
 */
export interface TodoRepeat {
  /**
   * `HH:MM`，`00:00`–`23:59`，本地时间。
   */
  at: string;
  /**
   * Twin 对这个模板复制出来的项执行 `done` 时，daemon 直接把那一项关闭，并归档它派出的本机会话（docs/spec/daemon.md § 26.9）；
   * 缺省 false，false 时不出现。
   * 任何一种规则都能带。
   */
  auto_close?: boolean;
  /**
   * `kind = interval` 时必填（别的种类不能带）：在哪些日子里生效。
   */
  days?: TodoRepeatDays | null;
  /**
   * `kind = interval` 时必填（别的种类不能带）：两次之间隔多少分钟，15–720。
   */
  every_min?: number | null;
  /**
   * 给这个模板一张跨次保留的「键 → 值」小表，由它复制出来的各次会话里的 agent 用 `anycon todo state` 读写
   * （`todo.state_*`，docs/spec/daemon.md § 26.11）。缺省 false，false 时不出现；只由人设置。关掉不删已有的条目。
   */
  keep_state?: boolean;
  kind: TodoRepeatKind;
  /**
   * 下一次复制的时间（节点此刻算出来的，不存；请求里带了也忽略）。模板已关闭时没有。算在 daemon 上，是因为规则按节点的时区。
   */
  next_ms?: number | null;
  /**
   * `keep_state` 开着时，派发复制出来的项的第一条消息缺省带 daemon 的一段用法说明；这一项为 true 表示不带（用户自己在正文里写）。
   * 缺省 false，false 时不出现：所以「带说明」是不出现这个字段的那一种，旧客户端没见过它也照常是带说明。只能和 `keep_state` 一起为
   * true（否则 `invalid`，`data.reason = "state_hint_off"`）；只由人设置。
   */
  state_hint_off?: boolean;
  /**
   * `kind = interval` 时必填（别的种类不能带）：当天最后一个时间点不晚于它，`HH:MM`，同一天内严格晚于 `at`。
   */
  until?: string | null;
  /**
   * 1–7，周一 = 1（ISO）；`kind = weekly`、或 `kind = interval` 且 `days = weekly` 时必填，别的情况不能带。
   */
  weekday?: number | null;
}
export interface TodoSource {
  /**
   * 经 hub 来的调用带上发起设备的 id；`kind = twin` 时是那台 Twin 设备（另一个节点的 Twin，docs/spec/daemon.md § 27.3）的设备 id。
   */
  device_id?: string | null;
  kind: TodoSourceKind;
  /**
   * 这一项是从哪个会话里来的（只有 `kind = agent` 才可能有；会话之后被删，这个字段原样留着）。
   */
  session_id?: string | null;
  /**
   * `kind = repeat` 时是复制出这一项的周期项（模板）的 id；模板被删后原样留着。
   */
  todo_id?: string | null;
}
/**
 * `flow.validate` 的参数：只校验，不保存；`flow.id` 可以缺省。
 */
export interface FlowValidateParams {
  flow: Flow;
}
/**
 * `flow.validate` 的结果；有错误时没有 `bounds`。
 */
export interface FlowValidateResult {
  bounds?: FlowBounds | null;
  errors: FlowIssue[];
  warnings: FlowIssue[];
}
export interface FsListParams {
  /**
   * `<项目名>/<项目内的相对路径>`，如 `my-app/src`。第一段是关联项目的名字时，其余部分相对那个目录解析，
   * 并且不能走出它；否则相对 workspace 根解析（`""` 列根目录本身，不含关联项目）。
   */
  path: string;
}
export interface FsListResult {
  entries: FsEntry[];
}
export interface FsEntry {
  bytes: number;
  is_dir: boolean;
  modified_at_ms: number;
  name: string;
}
export interface FsReadParams {
  /**
   * 缺省 `text`。
   */
  encoding?: FsReadEncoding & string;
  /**
   * 读多少**原始字节**。`encoding = text`：默认 1 MiB，上限 10 MiB。`encoding = base64`：一次最多一块（512 KiB，和
   * `blob.get` 一样），缺省就是一块，超过的按一块算（不报错）；`0` 只回大小、不带数据。
   */
  max_bytes?: number | null;
  /**
   * 从文件的第几个字节读起，缺省 0。只有 `encoding = base64` 能用：大文件按块一块一块读，一个响应不会长时间占住设备到 daemon
   * 那条有序的传输。`text` 模式下 `offset > 0` 是 `invalid`。
   */
  offset?: number;
  /**
   * 解析规则同 `FsListParams.path`。
   */
  path: string;
}
export interface FsReadResult {
  /**
   * `text` 模式：文件是二进制（不返回内容）。`base64` 模式：按**这一块**的内容判断（前 8 KiB 里有 NUL、或不是合法的
   * UTF-8），只有 `offset = 0` 的那一块说明整个文件；从中间读起的块可能从半个字符开始，客户端不要依赖它。
   */
  binary: boolean;
  /**
   * 文件的总字节数（不是读到的）。分块读的时候每一块都带着它：总数变了说明文件在读的过程中被改写过。
   */
  bytes: number;
  /**
   * `encoding = base64` 时读到的字节（至多一块；`offset` 在文件末尾或之后时为空串）；`text` 模式没有这个字段。
   */
  data_base64?: string | null;
  /**
   * `encoding = base64` 时 `data_base64` 从文件的第几个字节开始（原样回显请求的 `offset`）；`text` 模式没有这个字段。
   * 不认识 `offset` 的旧 daemon 不会带它，客户端据此知道分块读不能用。
   */
  offset?: number | null;
  /**
   * UTF-8 文本；二进制文件 `text` 为空且 `binary = true`。`encoding = base64` 时恒为空。
   */
  text: string;
  /**
   * 文件在读到的这一段**之后**还有内容（`offset + 读到的字节数 < bytes`）。
   */
  truncated: boolean;
}
export interface IntegrationAcceptParams {
  description?: string | null;
  id: string;
  project?: string | null;
  title: string;
}
export interface IntegrationConnectionPutParams {
  capabilities: IntegrationCapability[];
  config?: {
    [k: string]: string;
  };
  enabled: boolean;
  id?: string | null;
  label: string;
  plugin_id: string;
  secrets?: {
    [k: string]: string;
  };
}
export interface IntegrationHostedDisableParams {
  id: string;
  purge?: boolean;
}
export interface IntegrationHostedEnableParams {
  confirmation: string;
  id: string;
}
export interface IntegrationIdParams {
  id: string;
}
export interface IntegrationInbox {
  items: IntegrationInboxItem[];
  next_cursor?: string | null;
}
export interface IntegrationInboxItem {
  can_reply: boolean;
  connection_id: string;
  connection_label: string;
  event: string;
  id: string;
  received_at_ms: number;
  sender?: string | null;
  source: {
    [k: string]: string;
  };
  text?: string | null;
  todo_id?: string | null;
}
export interface IntegrationInboxParams {
  /**
   * 以相同筛选条件请求下一页时，回传上一页的游标。
   */
  cursor?: string | null;
  id?: string | null;
  limit?: number | null;
  pending_only?: boolean | null;
  todo_id?: string | null;
}
export interface IntegrationInstallParams {
  expected_manifest_sha256?: string | null;
  expected_sha256?: string | null;
  path: string;
}
export interface IntegrationPassthroughPreview {
  confirmation: string;
  operator: string;
  origin: string;
}
export interface IntegrationPluginInitialize {
  plugin_id: string;
  protocol: number;
}
export interface IntegrationPluginOpen {
  capabilities: IntegrationCapability[];
  config: {
    [k: string]: string;
  };
  connection_id: string;
  cursor?: string | null;
  secrets: {
    [k: string]: string;
  };
}
export interface IntegrationPluginOpened {
  account_id?: string | null;
}
export interface IntegrationPluginPoll {
  cursor?: string | null;
}
export interface IntegrationPluginPollResult {
  cursor?: string | null;
  events: IntegrationEvent[];
}
export interface IntegrationEvent {
  business_key?: string | null;
  fields?: {
    [k: string]: string;
  };
  id: string;
  kind: IntegrationEventKind;
  name: string;
  occurred_at_ms?: number | null;
  reply_ref?: string | null;
  sender?: string | null;
  text?: string | null;
}
export interface IntegrationPluginSend {
  delivery_id: string;
  reply_ref?: string | null;
  target?: {
    [k: string]: string;
  } | null;
  text: string;
}
export interface IntegrationReplyParams {
  id: string;
  request_id: string;
  text: string;
}
export interface IntegrationRulePutParams {
  action: IntegrationAction;
  event: string;
  filters?: {
    [k: string]: string;
  };
  id?: string | null;
  source_connection_id?: string | null;
  source_label?: string | null;
  target?: {
    [k: string]: string;
  } | null;
  target_connection_id?: string | null;
}
export interface IntegrationSendParams {
  id: string;
  request_id: string;
  target: {
    [k: string]: string;
  };
  text: string;
}
export interface IntegrationSetEnabledParams {
  enabled: boolean;
  id: string;
}
export interface IntegrationStatus {
  connections: IntegrationConnection[];
  deliveries: IntegrationDelivery[];
  dropped_notices: number;
  local_listener_configured: boolean;
  local_listener_ready: boolean;
  plugins: IntegrationPluginManifest[];
  rules: IntegrationRule[];
}
export interface IntegrationConnection {
  callback_path?: string | null;
  capabilities: IntegrationCapability[];
  condition: IntegrationCondition;
  enabled: boolean;
  hosted?: IntegrationHostedPreview | null;
  /**
   * 接收服务尚未确认当前规则授权。
   */
  hosted_authorization_pending?: boolean;
  hosted_draining: boolean;
  hosted_status?: HostedStatus | null;
  hosted_status_at_ms?: number | null;
  id: string;
  label: string;
  mode: IntegrationMode;
  /**
   * 外发认证失效后暂停发送和回复。接收及托管暂存状态独立。
   */
  outbound_paused?: boolean;
  plugin_id: string;
  stale_hosted_events: number;
}
export interface IntegrationHostedPreview {
  confirmation: string;
  credentials: string[];
  max_bytes: number;
  max_events: number;
  notice_version: number;
  operator: string;
  origin: string;
  retention_ms: number;
  verifier: string;
}
export interface HostedStatus {
  expired_events: number;
  last_ack_ms?: number | null;
  oldest_expiry_ms?: number | null;
  quarantined_events: number;
  queued_bytes: number;
  queued_events: number;
  rejected_events: number;
}
export interface IntegrationDelivery {
  attempts: number;
  connection_id: string;
  created_at_ms: number;
  id: string;
  state: IntegrationDeliveryState;
}
export interface IntegrationPluginManifest {
  args?: string[];
  capabilities: IntegrationCapability[];
  entry: string;
  events?: IntegrationEventManifest[];
  exclusive?: IntegrationCapability[][];
  fields?: IntegrationFieldManifest[];
  http?: IntegrationHttpManifest | null;
  id: string;
  label?: {
    [k: string]: string;
  };
  protocol: number;
  runtime?: IntegrationRuntime | null;
  secrets?: {
    [k: string]: IntegrationCapability[];
  };
  sender_config?: string | null;
  source_fields?: {
    [k: string]: string;
  };
  version: string;
}
export interface IntegrationEventManifest {
  filters?: string[];
  kind: IntegrationEventKind;
  label?: {
    [k: string]: string;
  };
  name: string;
  reply?: boolean;
}
export interface IntegrationFieldManifest {
  key: string;
  kind: string;
  label?: {
    [k: string]: string;
  };
  required?: boolean;
}
export interface IntegrationHttpManifest {
  content_types: string[];
  headers: string[];
  hosted_secrets?: string[];
  hosted_verifier?: string | null;
  timeout_ms: number;
}
export interface IntegrationRule {
  action: IntegrationAction;
  event: string;
  filters: {
    [k: string]: string;
  };
  id: string;
  source_connection_id?: string | null;
  source_label?: string | null;
  target?: {
    [k: string]: string;
  } | null;
  target_connection_id?: string | null;
}
export interface IntegrationWebhookRequest {
  body_base64: string;
  headers: {
    [k: string]: string;
  };
  received_at_ms: number;
}
export interface JobCancelParams {
  job_id: string;
}
export interface JobDone {
  error?: string | null;
  job_id: string;
  ok: boolean;
}
export interface JobProgress {
  job_id: string;
  log_line?: string | null;
  percent?: number | null;
  stage: string;
}
export interface JobStarted {
  job_id: string;
}
export interface JudgeInfo {
  advisor?: string | null;
  backends: JudgeBackendInfo[];
  daily_calls: number;
  extract?: string | null;
  flow?: string | null;
  triage?: string | null;
}
export interface JudgeBackendInfo {
  agent?: string | null;
  /**
   * 生效的思考深度；只有 `anthropic` 格式且设了才给。
   */
  effort?: JudgeEffort | null;
  format?: JudgeApiFormat | null;
  kind: JudgeBackendKind;
  /**
   * 生效的输出 token 上限；只有 `api` 后端给。
   */
  max_output_tokens?: number | null;
  model?: string | null;
  name: string;
  problem?: JudgeProblem | null;
  /**
   * 可以用 `node.set_judge_backend` / `node.delete_judge_backend` 远程改 / 删。用环境变量里的密钥（`api_key_env`）
   * 或回环 `http` 地址的后端是在机器上定义的，只能在机器上改，这里是 `false`。旧 daemon 不给，读作 `false`。
   */
  remote_editable?: boolean;
  /**
   * 生效的单次调用时限（毫秒），含缺省值。旧 daemon 不给。
   */
  timeout_ms?: number | null;
}
/**
 * B → A，累计确认同一运行的事件、调用和撤回。
 */
export interface MirrorAckParams {
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 已连续收到的最后一个序号。mirror.event、mirror.call、mirror.call_cancel 共用序号，每个运行从 1 递增。
   */
  seq: number;
}
/**
 * A → B，源节点公开的一个镜像 agent。
 */
export interface MirrorAgent {
  /**
   * 是否支持用户直接指定模型。
   */
  allow_custom_model: boolean;
  /**
   * A 上的 agent 标识。
   */
  id: string;
  /**
   * 不可用的原因。
   */
  issue?: MirrorAgentIssue | null;
  /**
   * 显示名称。
   */
  label: string;
  /**
   * 模型、思考等级及缺省值。
   */
  models: ModelInfo[];
  /**
   * A 上这个 agent 被镜像时带有可用的审查器，B 可以为它选择 Auto 模式。缺省 false。
   */
  reviewer?: boolean;
  /**
   * 当前可用性。
   */
  status: AgentStatus;
  /**
   * 安装版本。
   */
  version?: string | null;
}
/**
 * A → B，镜像 agent 不可用的原因。
 */
export interface MirrorAgentIssue {
  /**
   * 稳定的原因码。
   */
  code: string;
  /**
   * 显示给用户的说明。
   */
  message: string;
}
/**
 * B → A，重连后订阅同一运行并请求补发。
 */
export interface MirrorAttachParams {
  /**
   * B 已连续收到的最后一个序号。mirror.event、mirror.call、mirror.call_cancel 共用序号，每个运行从 1 递增。
   * 0 表示从头补发。
   */
  after_seq: number;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
}
/**
 * A → B，告知断线期间的消息能否完整补发。
 */
export interface MirrorAttachResult {
  /**
   * 为真表示无法补齐，B 需要中断会话。
   */
  gap: boolean;
}
/**
 * A → B，mirror.call 通知，请求在项目节点执行工作区工具。
 */
export interface MirrorCall {
  /**
   * A 分配的调用标识，在本运行内唯一。
   */
  call_id: string;
  /**
   * 给工具的完整 JSON 参数。
   */
  input: unknown;
  /**
   * 子代理所属的父调用标识。
   */
  parent_tool_use_id?: string | null;
  /**
   * A 报的：这次调用被审查器放行过。缺省 false。
   */
  reviewed?: boolean;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
   */
  seq: number;
  /**
   * 工作区工具名。
   */
  tool: string;
  /**
   * 模型给出的工具调用标识。
   */
  tool_use_id?: string | null;
}
/**
 * A → B，撤回指定工作区调用。
 */
export interface MirrorCallCancel {
  /**
   * A 分配的调用标识，在本运行内唯一。
   */
  call_id: string;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
   */
  seq: number;
}
/**
 * B → A，取消指定轮次。
 */
export interface MirrorCancelParams {
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 要操作的轮次及其发起方。
   */
  turn: MirrorTurnId;
}
/**
 * A → B，一条远程检查：`mirror.check_get` 的结果和 `mirror.check_done` 通知（§ 30.22）。
 */
export interface MirrorCheck {
  check_id: string;
  /**
   * `status = failed` 时有，`code` 是 `spawn`、`git` 或 `interrupted`。
   */
  error?: FlowExecError | null;
  exit?: MirrorCheckExit | null;
  /**
   * `status = done` 时有：输出末尾加结尾那一行。内容：不进日志、不进审计，按不可信内容处理。
   */
  output?: string | null;
  /**
   * `status = done` 时有。
   */
  result?: MirrorCheckVerdict | null;
  status: MirrorCheckStatus;
}
/**
 * 检查命令是怎么结束的，只给 B 记审计用（§ 30.22）。
 */
export interface MirrorCheckExit {
  code?: number | null;
  /**
   * 被信号终止。
   */
  signal?: boolean;
  /**
   * 到了时限被杀掉。
   */
  timed_out?: boolean;
}
/**
 * B → A，`mirror.check_get` / `mirror.check_cancel` 的参数。
 */
export interface MirrorCheckIdParams {
  check_id: string;
}
/**
 * A → B，范围里一个项目的检查（§ 30.22）。
 */
export interface MirrorCheckProject {
  /**
   * `names` 里此刻在源节点上有定义的那些。
   */
  defined: string[];
  /**
   * 范围里的检查名。
   */
  names: string[];
  /**
   * 源节点上的项目名。
   */
  project: string;
}
/**
 * 范围里的一项：这台设备能在源节点的这个项目上跑哪几条检查（§ 30.22）。
 */
export interface MirrorCheckScope {
  /**
   * 检查名，写法同 `check.name`。
   */
  names: string[];
  /**
   * 源节点上的项目名。
   */
  project: string;
}
/**
 * B → A，`mirror.check_start`：在源节点上执行一次检查（§ 30.22）。
 */
export interface MirrorCheckStartParams {
  /**
   * 运行的基线提交，源节点的仓库必须已经有它。
   */
  base_sha: string;
  /**
   * 装着 `base_sha..input_sha` 的 git bundle 的 `blob_id`（`purpose = "git_bundle"` 上传）。
   */
  bundle?: string | null;
  /**
   * B 生成的小写带连字符 UUID；同一个 id、参数相同的重发原样返回，不跑第二遍。
   */
  check_id: string;
  /**
   * 要检查的提交。
   */
  input_sha: string;
  /**
   * 检查名；执行的是源节点上定义的同名命令。
   */
  name: string;
  /**
   * 源节点上的项目名。
   */
  project: string;
}
/**
 * A → B，`mirror.check_start` 的结果。
 */
export interface MirrorCheckStartResult {
  /**
   * 源节点接受这条检查的时间。
   */
  accepted_ms: number;
}
/**
 * A → B，这条连接此刻能在源节点上跑的检查（§ 30.22）。不带命令行。
 */
export interface MirrorChecksStatus {
  /**
   * 同时最多几条。
   */
  max: number;
  /**
   * 范围里的项目。
   */
  projects: MirrorCheckProject[];
  /**
   * 本地日内还可以跑几次。
   */
  remaining: number;
}
/**
 * B → A，每次启动或续接时从项目重新收集的上下文。
 */
export interface MirrorContext {
  /**
   * 项目根目录的 AGENTS.md。
   */
  agents_md?: string | null;
  /**
   * 项目根目录的 CLAUDE.md。
   */
  claude_md?: string | null;
  /**
   * 工作目录和所在机器的说明。
   */
  environment: string;
  /**
   * 本会话追加的系统提示。
   */
  system_prompt_append?: string | null;
}
/**
 * B → A，对源 agent 提问的答复，与 permission.respond 的答复字段相同。
 */
export interface MirrorDecision {
  /**
   * 按问题 id 索引的表单答案。
   */
  answers?: {
    [k: string]: unknown;
  } | null;
  /**
   * 这次答复不是人做的：B 的 daemon 自动答复（超时、取消、不支持的请求），`message` 是它写的原因。A 上的 adapter 据此
   * 把交给 agent 的那句话报告回来（`agent_input`），B 记进会话历史。缺省 `false`；旧的 B 不发。
   */
  automatic?: boolean;
  /**
   * 附给 agent 的说明。
   */
  message?: string | null;
  /**
   * 所选选项 id。
   */
  option_id?: string | null;
}
/**
 * A → B，mirror.event 通知，与工作区调用和撤回按序交付。
 */
export interface MirrorEventNotice {
  /**
   * 源发出的事件。
   */
  event: MirrorEvent;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
   */
  seq: number;
}
/**
 * B → 人的客户端，描述项目节点到一个源节点的连接。
 */
export interface MirrorLink {
  /**
   * 项目节点 B 在 A 上登记的镜像设备 id。
   */
  device_id?: string | null;
  /**
   * 源节点的静态公钥指纹。
   */
  fingerprint: string;
  /**
   * 源节点显示名。
   */
  name: string;
  /**
   * 源节点 A 的设备 id。
   */
  node_id: string;
  /**
   * B 当前是否连着 A。
   */
  online: boolean;
  /**
   * 配对时的 Unix 毫秒时间。
   */
  paired_ms: number;
  /**
   * 上一次收到的 mirror.status，尚未取到时省略。
   */
  status?: MirrorStatus | null;
  /**
   * B 的主人是否信任这条连接上 A 的审查器。缺省 false。
   */
  trust_reviewer?: boolean;
}
/**
 * A → B，mirror.status 返回本连接能使用的 agent 和额度。
 */
export interface MirrorStatus {
  /**
   * 范围内可镜像的 agent。
   */
  agents: MirrorAgent[];
  /**
   * 远程检查（§ 30.22）：A 的开关开着、给这条连接的检查范围不空时给出。
   */
  checks?: MirrorChecksStatus | null;
  /**
   * A 的镜像源总开关。
   */
  enabled: boolean;
  /**
   * 源节点的显示名。
   */
  name: string;
  /**
   * 是否暂停这条连接。
   */
  paused: boolean;
  /**
   * 可再启动的并发运行数。
   */
  remaining_runs: number;
  /**
   * 本地日内还可开启的用户轮数。
   */
  remaining_turns: number;
}
/**
 * 人的客户端 → B，用 A 签发的短码建立镜像连接。
 */
export interface MirrorLinkParams {
  /**
   * 源节点签发的镜像短码。
   */
  code: string;
  /**
   * 主人确认用的 B 的节点口令，本机调用可省略。
   */
  confirm?: string | null;
  /**
   * 源节点 A 的设备 id。
   */
  node_id: string;
}
/**
 * 人的客户端 → B，打开或关掉对这条连接上审查器的信任。
 */
export interface MirrorLinkSetParams {
  /**
   * 打开信任时主人确认用的 B 的节点口令，本机调用可省略。
   */
  confirm?: string | null;
  /**
   * 源节点 A 的设备 id。
   */
  node_id: string;
  /**
   * 是否信任这条连接上 A 的审查器。
   */
  trust_reviewer: boolean;
}
/**
 * B → 人的客户端，返回曾建立且尚未忘掉的连接。
 */
export interface MirrorLinksResult {
  /**
   * 已配对的源节点列表。
   */
  links: MirrorLink[];
}
/**
 * B → A，答复源 agent 的提问。
 */
export interface MirrorRespondParams {
  /**
   * 用户选择和表单答案。
   */
  decision: MirrorDecision;
  /**
   * A 分配的提问标识。
   */
  request_id: string;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
}
/**
 * B → A，交付一次工作区工具调用的结果。
 */
export interface MirrorResultParams {
  /**
   * A 分配的调用标识，在本运行内唯一。
   */
  call_id: string;
  /**
   * 按原顺序返回的文本和图片。
   */
  content: MirrorContent[];
  /**
   * 工具执行是否失败。
   */
  is_error: boolean;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
}
/**
 * B → A，shutdown 停止进程并保留记录，forget 删除运行记录。
 */
export interface MirrorRunParams {
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
}
/**
 * A → 人的客户端，源节点对单个镜像设备开放的范围。
 */
export interface MirrorScope {
  /**
   * 允许镜像的 agent id；空列表不开放任何 agent。
   */
  agents: string[];
  /**
   * 能跑的远程检查（§ 30.22）；空列表什么都不能跑。至多 20 个项目，每个至多 20 个名字。
   */
  checks?: MirrorCheckScope[];
  /**
   * 源节点每个本地日接受的远程检查次数上限，1–1000。
   */
  daily_checks?: number;
  /**
   * 源节点每个本地日接受的用户轮数上限。
   */
  daily_turns: number;
  /**
   * 同时进行的远程检查数上限，1–4。
   */
  max_checks?: number;
  /**
   * 同时进行的运行数上限。
   */
  max_runs: number;
  /**
   * 允许的模型 id；空列表允许范围内 agent 的全部模型。
   */
  models: string[];
  /**
   * 是否暂停这条连接。
   */
  paused: boolean;
}
/**
 * 人的客户端 → A，读取这台设备的范围和用量。
 */
export interface MirrorScopeGetParams {
  /**
   * 镜像设备 B 的设备 id。
   */
  requester: string;
}
/**
 * A → 人的客户端，返回范围和今天的用量。
 */
export interface MirrorScopeGetResult {
  /**
   * 连接目前的范围。
   */
  scope: MirrorScope;
  /**
   * 源节点本地日内这台设备已使用的远程检查次数。
   */
  used_checks?: number;
  /**
   * 源节点本地日内这台设备已使用的轮数。
   */
  used_turns: number;
}
/**
 * 人的客户端 → A，仅修改请求中出现的字段，空列表清除相应名单。
 */
export interface MirrorScopeSetParams {
  /**
   * 允许镜像的 agent id；空列表不开放任何 agent。
   */
  agents?: string[] | null;
  /**
   * 能跑的远程检查，整份替换；空列表清除。经 hub 只能给原来的子集，放宽只在机器上（§ 30.22）。
   */
  checks?: MirrorCheckScope[] | null;
  /**
   * 每个本地日的远程检查次数上限，1–1000。经 hub 只能调小。
   */
  daily_checks?: number | null;
  /**
   * 源节点每个本地日接受的用户轮数上限。
   */
  daily_turns?: number | null;
  /**
   * 同时进行的远程检查数上限，1–4。经 hub 只能调小。
   */
  max_checks?: number | null;
  /**
   * 同时进行的运行数上限。
   */
  max_runs?: number | null;
  /**
   * 允许的模型 id；空列表允许范围内 agent 的全部模型。
   */
  models?: string[] | null;
  /**
   * 是否暂停这条连接。
   */
  paused?: boolean | null;
  /**
   * 镜像设备 B 的设备 id。
   */
  requester: string;
}
/**
 * B → A，发送用户消息并开启一个 B 分配的轮次。
 */
export interface MirrorSendParams {
  /**
   * B 的用户消息标识。
   */
  message_id: string;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 用户消息的文字。
   */
  text: string;
  /**
   * B 分配的 User 轮次标识，结束时原样回传。
   */
  turn: MirrorTurnId;
}
/**
 * B → A，修改这个运行的设置。
 */
export interface MirrorSetSettingsParams {
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 交给源 agent 的模型和思考等级。
   */
  settings: MirrorSettings;
}
/**
 * B → A，启动或修改运行时使用的设置。
 */
export interface MirrorSettings {
  /**
   * 模型 id，省略时使用源的缺省模型。
   */
  model?: string | null;
  /**
   * B 要这个运行用 A 上 agent 自己的审查器（会话的模式是 auto）。缺省 false。
   */
  review?: boolean;
  /**
   * 思考等级，省略时使用模型的缺省等级。
   */
  thinking?: string | null;
}
/**
 * A → B，mirror.set_settings 的结果。
 */
export interface MirrorSetSettingsResult {
  /**
   * 新设置是否需要重启进程才能生效。
   */
  restart_required: boolean;
}
/**
 * B → A，启动或续接指定运行。
 */
export interface MirrorSpawnParams {
  /**
   * A 上的 agent 标识。
   */
  agent: string;
  /**
   * B 当前的项目上下文。
   */
  context: MirrorContext;
  /**
   * B 生成的运行 UUID，续接时沿用。
   */
  run_id: string;
  /**
   * 交给源 agent 的模型和思考等级。
   */
  settings: MirrorSettings;
  /**
   * B 提供的工具表。
   */
  tools: MirrorToolSpec[];
}
/**
 * B → A，提供给模型的一个工作区工具。
 */
export interface MirrorToolSpec {
  /**
   * 模型可见的用法说明。
   */
  description: string;
  /**
   * 工具参数的 JSON Schema。
   */
  input_schema: unknown;
  /**
   * 工具名。
   */
  name: string;
  /**
   * 是否只读。
   */
  read_only: boolean;
  /**
   * 这个工具的调用在审查的运行里要先过审查器。缺省 false。
   */
  review?: boolean;
}
/**
 * A → B，mirror.spawn 的结果。
 */
export interface MirrorSpawnResult {
  /**
   * 是否续接了已有对话。
   */
  resumed: boolean;
}
/**
 * 工作区 server → A，执行一次工具调用。
 */
export interface MirrorToolCallParams {
  id: string;
  input: unknown;
  token: string;
  tool: string;
  tool_use_id?: string | null;
}
export interface MirrorToolCallResult {
  content: MirrorContent[];
  is_error: boolean;
}
/**
 * 工作区 server → A，撤回仍在等待结果的调用。
 */
export interface MirrorToolCancelParams {
  id: string;
  token: string;
}
/**
 * 工作区 server → A，读取该运行的工具表。
 */
export interface MirrorToolListParams {
  token: string;
}
export interface MirrorToolListResult {
  tools: MirrorToolSpec[];
}
/**
 * 人的客户端 → B，忘掉到指定源节点的连接。
 */
export interface MirrorUnlinkParams {
  /**
   * 源节点 A 的设备 id。
   */
  node_id: string;
}
export interface NodeAuditParams {
  device_id?: string | null;
  limit?: number | null;
  since_ms?: number | null;
}
export interface NodeAuditResult {
  entries: AuditEntry[];
}
export interface AuditEntry {
  action: string;
  detail?: unknown;
  device_id: string;
  device_name: string;
  target?: string | null;
  ts_ms: number;
}
/**
 * `node.get_config` / `node.set_config` 的结果：白名单里的全部配置项（顺序固定，按段分组）。
 */
export interface NodeConfigResult {
  items: ConfigItem[];
  /**
   * 主人确认的状态；旧 daemon 不给 = 不支持（放宽类的改动只能在机器上做）。
   */
  owner_confirm?: OwnerConfirm | null;
}
/**
 * 节点的主人确认状态（`node.get_config` / `node.set_config` 的结果里）。旧 daemon 没有这个字段 = 不支持主人确认。
 */
export interface OwnerConfirm {
  /**
   * `status = ready` 且连续输错太多次时：还要等多久才接受下一次确认。
   */
  retry_after_ms?: number | null;
  status: OwnerConfirmStatus;
}
/**
 * `node.delete_judge_backend` 参数。名字不存在 → `not_found`；是在机器上定义的后端 → `forbidden`（`data.reason = "local_backend"`）。
 */
export interface NodeDeleteJudgeBackendParams {
  name: string;
}
export interface NodeDevicesResult {
  devices: PeerDevice[];
}
/**
 * 已配对的客户端设备（daemon 视角）。
 */
export interface PeerDevice {
  device_id: string;
  /**
   * Noise 静态公钥的指纹（短 hex）。
   */
  fingerprint: string;
  kind: DeviceKind;
  last_seen_ms?: number | null;
  name: string;
  online: boolean;
  paired_at_ms: number;
}
/**
 * `node.direct_close` 的参数。
 */
export interface NodeDirectCloseParams {
  /**
   * 为 true 时只关闭试用窗口；缺省或为 false 时也可关闭常开的监听。
   */
  trial_only?: boolean | null;
}
/**
 * `node.direct_open` 的结果。
 */
export interface NodeDirectOpenResult {
  /**
   * 试用窗口的截止时间；已经常开时不给。
   */
  expires_at_ms?: number | null;
  port: number;
}
export interface NodeDoctorResult {
  checks: DoctorCheck[];
}
export interface DoctorCheck {
  detail: string;
  fix?: string | null;
  id: string;
  ok: boolean;
}
/**
 * `node.enroll_approve` 参数。
 */
export interface NodeEnrollApproveParams {
  enroll_id: string;
  /**
   * `scan` 必填：二维码里的 32 字节密钥（hex）。`code` 不带。
   */
  secret?: string | null;
}
/**
 * `node.enroll_approve` 结果。`code` 请求返回 6 位码（只给批准的这一台）；`scan` 两个字段都为空。
 */
export interface NodeEnrollApproveResult {
  code?: string | null;
  expires_at_ms?: number | null;
}
/**
 * `node.enroll_code` 结果：主动生成的 6 位接入码。
 */
export interface NodeEnrollCodeResult {
  code: string;
  expires_at_ms: number;
}
/**
 * `node.enroll_deny` 参数。
 */
export interface NodeEnrollIdParams {
  enroll_id: string;
}
/**
 * `node.enroll_list` 结果。
 */
export interface NodeEnrollListResult {
  enrolls: EnrollInfo[];
}
/**
 * D→C notification `node.enroll_resolved`：发给所有在线的已配对设备，让别的设备收起批准卡片。
 */
export interface NodeEnrollResolved {
  /**
   * 批准 / 拒绝的设备；daemon 自己判定的（过期、失败、完成）为空。
   */
  by_device?: string | null;
  enroll_id: string;
  result: EnrollResult;
}
/**
 * `node.enroll_status` 结果。
 */
export interface NodeEnrollStatusResult {
  /**
   * `enroll.approval`：是否接受扫码批准和接入码。
   */
  approval: boolean;
  password: EnrollPasswordStatus;
}
/**
 * `node.get_config` 参数。整个参数对象可以省略（等于全部缺省）。
 */
export interface NodeGetConfigParams {
  /**
   * 返回全部项。缺省 `false`：只返回已发布的客户端认识的项，也就是去掉 `kind = list` 的项和非开关（`kind` 不是 `bool`）的
   * `tighten_only` 项——旧客户端不认识 `list`，并且把 `tighten_only` 一律当成「只能关掉的开关」。
   */
  extended?: boolean;
}
/**
 * `node.info` 结果。
 */
export interface NodeInfo {
  /**
   * `capabilities.blobs` 为 true 时给出。
   */
  attachment_limits?: NodeAttachmentLimits | null;
  capabilities: NodeCapabilities;
  /**
   * 本地直连常开且在监听时给出；试用窗口和 Twin 设备都不给。
   */
  direct?: NodeDirect | null;
  /**
   * 分组名（`[hub] group`）：名字相同的节点客户端合并显示；是标签，不是访问控制。为空或旧 daemon 时不给。
   */
  group?: string | null;
  /**
   * 判断后端的脱敏状态。
   */
  judge?: JudgeInfo | null;
  /**
   * `[mirror] checks`：当前已开启替镜像设备执行检查（§ 30.22）。
   */
  mirror_checks?: boolean;
  /**
   * 当前已开启作为镜像源提供 agent。
   */
  mirror_source?: boolean;
  /**
   * 当前已开启使用其他节点的镜像 agent。
   */
  mirror_target?: boolean;
  name: string;
  node_id: string;
  /**
   * daemon 启动时读取的机器操作系统和架构；尚未读到或旧 daemon 时不给。
   */
  os?: NodeOs | null;
  /**
   * daemon 编译时的操作系统和架构，例如 `windows-x86_64`。
   */
  platform: string;
  protocol_version: number;
  started_at_ms: number;
  /**
   * 当前 RPC 压缩设置；客户端按它决定发送方式，未知时使用默认值。
   */
  transport?: NodeTransportSettings | null;
  /**
   * `[twin] accept_links`：这个节点现在接受别的节点的 Twin 连接（docs/spec/daemon.md § 27.2）。旧 daemon 没有这个字段，读作 `false`。
   */
  twin_accept_links?: boolean;
  /**
   * 当前机器的更新开关、安装方式和最近一次安装的状态。
   */
  update?: NodeUpdateStatus | null;
  /**
   * 更新检查（ADR-57）知道有比这个 daemon 更新的正式版本时给出；没有更新的版本、检查关着、还没检查成功过，
   * 以及旧 daemon，都不给。
   */
  update_available?: NodeUpdateAvailable | null;
  version: string;
  /**
   * 主根。多个根时看 `workspace_roots`。
   */
  workspace_root?: string | null;
  /**
   * 所有 workspace 根，主根在最前，额外根按配置顺序。老版本的 daemon 不给，客户端当作只有 `workspace_root` 一个。
   */
  workspace_roots?: WorkspaceRootInfo[];
  /**
   * `capabilities.worktree` 为 true 时给出。
   */
  worktree?: NodeWorktreeSettings | null;
}
/**
 * 附件的上限（`node.info`），客户端据此在上传之前就拒绝明显超限的文件。
 */
export interface NodeAttachmentLimits {
  /**
   * 单个附件的字节上限（`sessions.max_attachment_bytes`，热加载；这里是 `node.info` 被调用那一刻的值）。
   */
  max_bytes: number;
  /**
   * 一条消息的附件字节合计上限。
   */
  max_message_bytes: number;
  /**
   * 一条消息至多带几个附件。
   */
  max_per_message: number;
}
export interface NodeCapabilities {
  /**
   * 支持 `agent.usage`：不开会话也能读各 agent 登录账号的用量窗口（docs/spec/daemon.md § 5.8）。
   * 旧 daemon 没有这个字段，读作 false：用量只跟着会话的 `turn_done` 来。
   */
  agent_usage?: boolean;
  audit: boolean;
  blobs: boolean;
  /**
   * 支持本地直连（ADR-80）。旧 daemon 没有这个字段，读作 false。
   */
  direct?: boolean;
  /**
   * `todo.dispatch` 和 `flow.start` 认 `origin_session`：会话里的 agent 可以替用户派发和开始运行
   * （docs/spec/daemon.md § 22.9）。旧 daemon 没有这个字段，读作 false：它会忽略 `origin_session`、不做那层检查，
   * 所以 CLI 在 agent 里看到 false 就不发请求。
   */
  dispatch_from_session?: boolean;
  /**
   * daemon 能把任意类型的文件交给任何会话的 agent（非图片、agent 不原生收的图片落到会话工作目录，ADR-44）。
   * 为 false（旧 daemon）时客户端只能上传图片。
   */
  file_attachments?: boolean;
  /**
   * 支持流程的定义、运行和人的控制（docs/spec/daemon.md § 30）。旧 daemon 没有这个字段，读作 false。
   */
  flow?: boolean;
  /**
   * 运行结束之后在它主线的会话里正常结束的轮会记成这一项的 `result`（带 `run_id`），`activity` 也跟着这些会话走
   * （docs/spec/daemon.md § 30.11）。旧节点缺省为 false：结束了的运行一直是 `review`。
   */
  flow_follow_up?: boolean;
  /**
   * 支持流程并行构件、并行逐项和合并（§ 30.21）；旧节点缺省为 false。
   */
  flow_parallel?: boolean;
  /**
   * 运行可以把 `check` 步骤放到别的节点上执行（§ 30.22）；旧节点缺省为 false。
   */
  flow_remote_check?: boolean;
  /**
   * `flow.start` 认 `rework`：对结束了的运行的交付提出修改，从交付的提交开一次新的运行（docs/spec/daemon.md
   * § 30.6「返工」）。旧 daemon 没有这个字段，读作 false：它会忽略 `rework`、当作普通的开始，客户端按能力位才提供。
   */
  flow_rework?: boolean;
  /**
   * 支持流程路由、检查、判断和起草（§ 30.12）。
   */
  flow_routing?: boolean;
  fs: boolean;
  /**
   * 支持平台插件及外部来信。
   */
  integrations?: boolean;
  /**
   * 支持 `node.set_judge_backend` / `node.delete_judge_backend`，`node.info.judge.backends[]` 带 `remote_editable`。
   * 旧 daemon 没有这个字段，读作 false。
   */
  judge_backends?: boolean;
  /**
   * 能替镜像设备执行检查（§ 30.22）；旧节点缺省为 false。开没开见 `node.info.mirror_checks`。
   */
  mirror_checks?: boolean;
  /**
   * 该版本支持作为镜像源提供 agent。
   */
  mirror_source?: boolean;
  /**
   * 该版本支持使用其他节点的镜像 agent。
   */
  mirror_target?: boolean;
  /**
   * 支持 dev server 预览（`preview.*`，ADR-39），且节点配置 `preview.enabled = true`。
   */
  preview?: boolean;
  /**
   * 支持目录预览（`preview.open { dir }`，ADR-62），且节点开着预览。旧 daemon 没有这个字段，读作 false。
   */
  preview_dir?: boolean;
  /**
   * 支持 `preview.set_port_allowed`，`preview.ports` 认 `include_blocked`。旧 daemon 没有这个字段，读作 false。
   */
  preview_ports_admin?: boolean;
  /**
   * 支持规则提炼 RPC；没有该字段时按不支持处理。
   */
  rule_extract?: boolean;
  /**
   * 支持决策档案（`rule.*`，docs/spec/daemon.md § 23）。旧 daemon 没有这个字段，读作 false。
   */
  rules?: boolean;
  search: boolean;
  /**
   * 支持 `session.fork`。
   */
  session_fork?: boolean;
  /**
   * 支持 `session.fork` 的 `at_turn`（从某一轮结束时分叉）和 `session.fork_check`。旧 daemon 没有这个字段，读作 false。
   */
  session_fork_at_turn?: boolean;
  /**
   * 支持 `session.import_list` 和 `session.import`。
   */
  session_import?: boolean;
  /**
   * 支持 `session.read_file`（读会话里「读文件」调用读的图片 / 文本，docs/protocol.md § 5.4）。旧 daemon 没有这个字段，读作 false。
   */
  session_read_file?: boolean;
  /**
   * 支持 session.rewind 和 session.rewind_check。
   */
  session_rewind?: boolean;
  /**
   * 支持清单（`todo.*`，docs/spec/daemon.md § 21）。旧 daemon 没有这个字段，读作 false。
   */
  todo?: boolean;
  /**
   * 支持周期项（`Todo.repeat`，docs/spec/daemon.md § 26.9）。旧 daemon 没有这个字段，读作 false。
   */
  todo_repeat?: boolean;
  /**
   * 周期项支持 `kind = interval`、`auto_close`、`todo.repeat_now` 和 `repeat_created.manual`（docs/spec/daemon.md § 26.9）。
   * 旧 daemon 没有这个字段，读作 false。
   */
  todo_repeat_interval?: boolean;
  /**
   * 周期项支持跨次状态：`repeat.keep_state` / `state_hint_off`、`todo.state_*`、`todo.state_changed`、`todo.repeat_preview`、
   * 「经过」的 `state_usage` 和预览的 `segments`（docs/spec/daemon.md § 26.11）。旧 daemon 没有这个字段，读作 false。
   */
  todo_repeat_state?: boolean;
  /**
   * `todo.update`（关闭时）和 `todo.delete` 认 `if_active_run`（docs/spec/daemon.md § 30.11）。旧 daemon 没有这个字段，
   * 读作 false：它会忽略 `if_active_run`，照旧取消没结束的运行。
   */
  todo_run_guard?: boolean;
  /**
   * 支持 Twin 的调度和 RPC。
   */
  twin?: boolean;
  /**
   * 支持 `twin.delete_runs`（删除一段时间里的 Twin 运行记录，docs/spec/daemon.md § 26.8）。旧 daemon 没有这个字段，读作 false。
   */
  twin_delete_runs?: boolean;
  /**
   * daemon 提供 `twin.stats`，`twin.get` 带 `last_run` / `next_wake_ms` / `queued` / `deferred`，`TwinRun` 带 `usage`
   * （docs/spec/daemon.md § 26.8）。旧 daemon 没有这个字段，读作 false。
   */
  twin_stats?: boolean;
  /**
   * 支持更新状态和 `node.update`。安装方式和机器级开关见 `node.info.update`。
   */
  update?: boolean;
  /**
   * 支持 `node.update_check`（立即检查新版本）。旧 daemon 没有这个字段，读作 false。
   */
  update_check?: boolean;
  /**
   * 有 workspace（文件夹即项目）。SDK 节点可能没有。
   */
  workspace: boolean;
  /**
   * 支持每会话 worktree、`session.git_status` / `diff` / `sync_base`（ADR-34）。daemon 找不到 `git` 时为 false。
   */
  worktree?: boolean;
}
/**
 * `node.info` 中常开的本地直连监听。
 */
export interface NodeDirect {
  port: number;
}
/**
 * 机器的操作系统和 CPU 架构，仅随端到端的 `node.info` 返回。
 */
export interface NodeOs {
  /**
   * 机器本身的 CPU 架构，采用 Rust 的写法，例如 `x86_64` 或 `aarch64`。
   */
  arch: string;
  /**
   * daemon 程序的架构，只在与机器架构不同时给出。
   */
  daemon_arch?: string | null;
  /**
   * 给人看的系统名，例如 `Windows 11 Pro`、`macOS 27.2` 或 `Ubuntu 26.04`。
   */
  name: string;
  /**
   * 系统版本号，例如 `11 (26300)`；读不到时不给。
   */
  version?: string | null;
}
/**
 * RPC 传输的发送设置；接收方始终接受压缩和未压缩消息。
 */
export interface NodeTransportSettings {
  /**
   * 最小明文字节数。远程编辑范围为 256–1048576，使用时也夹到此范围。
   */
  compress_min_bytes: number;
  /**
   * 达到阈值时尝试压缩，只有消息体变小才使用裸 DEFLATE。
   */
  compression: boolean;
}
export interface NodeUpdateStatus {
  auto: boolean;
  /**
   * 节点现在没在检查新版本（`update.check` 关着等）。旧 daemon 没有这个字段，读作 false。
   */
  check_disabled?: boolean;
  /**
   * 最近一次成功检查的时间；从没成功过则省略。旧 daemon 没有这个字段。
   */
  last_check_ms?: number | null;
  last_rollback?: UpdateRollback | null;
  managed_by: UpdateManagedBy;
  phase: UpdatePhase;
  reason?: UpdateReason | null;
  remote: boolean;
  version?: string | null;
}
export interface UpdateRollback {
  reason: UpdateReason;
  version: string;
}
/**
 * 有更新的版本（`node.info.update_available`）。daemon 只在 `latest` 是严格的 `X.Y.Z` 且比自己的版本新时给出；
 * `url` 由 daemon 用版本号拼出来，不取 anycon.ai 回应里的链接。
 */
export interface NodeUpdateAvailable {
  /**
   * 得到这个结果的那次检查的时间。
   */
  checked_at_ms: number;
  /**
   * 最新的正式版本，`X.Y.Z`，不带 `v`。
   */
  latest: string;
  /**
   * 这个版本的发布页：总是 `https://github.com/anycon-ai/anycon/releases/tag/v<latest>`。
   */
  url: string;
}
/**
 * 一个 workspace 根（ADR-45）。每个根下的一级子文件夹都是项目。
 */
export interface WorkspaceRootInfo {
  /**
   * 现在能用：daemon 启动时它是一个存在的目录，并且现在还在。不可用的根下的项目不出现在列表里，也不能在上面新建 / 克隆；
   * 配置只在启动时读，修好（挂上外接盘）之后要重启 daemon。
   */
  available: boolean;
  /**
   * canonical 绝对路径（根不可用时是展开后的配置值）。`workspace.create` / `clone` 的 `root` 取这里的值。
   */
  path: string;
  /**
   * 主根：放 `.scratch/`，不指定 `root` 时新项目建在这里。恰好有一个。
   */
  primary: boolean;
}
/**
 * 节点的 worktree 配置（`config.toml` 的 `[worktree]`），客户端据此决定新建会话的初始选择和分支名预览。
 */
export interface NodeWorktreeSettings {
  /**
   * 新分支名的前缀（`anycon` → `anycon/<slug>`）；空串 = 不加前缀。
   */
  branch_prefix: string;
  /**
   * git 项目里新会话默认在哪里工作。
   */
  default_mode: SessionWorkspaceMode;
}
/**
 * `node.logs` 参数。
 */
export interface NodeLogsParams {
  /**
   * 最低级别：只返回这个级别及更高级别的行。缺省 = 不过滤。
   */
  level?: NodeLogLevel | null;
  /**
   * 最多返回多少行，缺省 200，最大 1000（超出按 1000）。
   */
  lines?: number | null;
}
/**
 * `node.logs` 结果。
 */
export interface NodeLogsResult {
  /**
   * 日志行，旧的在前、新的在后；每行最多 2 KiB（超出的截断，行尾加 `…`）。
   */
  lines: string[];
  /**
   * 还有更早的行没有返回（行数到了上限，或扫描的日志量到了上限）。
   */
  truncated: boolean;
}
/**
 * A → 人的客户端，开一条只接受镜像设备的短码。
 */
export interface NodeMirrorLinkCodeResult {
  /**
   * 镜像配对短码。
   */
  code: string;
  /**
   * 短码过期的 Unix 毫秒时间。
   */
  expires_ms: number;
}
export interface NodePairBeginParams {
  /**
   * `true`（缺省）= 16 位短码（约 79 bit；链接、二维码、默认都是它）；`false` = 8 位（约 40 bit），
   * 只适合在自建 hub 上手输（ADR-29 修订：拿到 match_id 的恶意 hub 可以离线穷举 8 位短码）。
   */
  long?: boolean;
}
/**
 * `node.pair_begin` 结果。短码由 daemon 本地生成，hub 只拿到 match id。
 */
export interface NodePairBeginResult {
  /**
   * `XXXX-XXXX` 或 `XXXX-XXXX-XXXX-XXXX`。
   */
  code: string;
  expires_at_ms: number;
  /**
   * `${hub_public_url}/pair#code=XXXX-XXXX`。短码放在 URL fragment 里，浏览器不会把它发给 hub。
   */
  link: string;
}
export interface NodeRevokeDeviceParams {
  device_id: string;
}
/**
 * D→C notification `node.security_event`（同时发 `notify { category: security }`）。
 */
export interface NodeSecurityEvent {
  /**
   * 触发的已配对设备（如改口令、启停常开的直连）；本机操作为 `"local"`；接入、失败为空。
   */
  by_device?: string | null;
  /**
   * `device_enrolled`：新设备（认证过的）名称和 id。
   */
  device_id?: string | null;
  device_name?: string | null;
  /**
   * `password_failures` / `password_locked`：当时的连续失败次数。
   */
  failures?: number | null;
  kind: SecurityEventKind;
  method?: EnrollMethod | null;
  /**
   * `password_changed`：`true` = 设置 / 修改，`false` = 清除。
   */
  password_set?: boolean | null;
  ts_ms: number;
}
/**
 * `node.set_agent_defaults`：写 `config.agents.<id>.default_*`。
 */
export interface NodeSetAgentDefaultsParams {
  agent: string;
  mode?: string | null;
  model?: string | null;
  options?: {
    [k: string]: unknown;
  } | null;
  thinking?: string | null;
}
/**
 * `node.set_config` 参数。所有改动先校验，任何一项不合法就一项都不写。
 *
 * 错误：
 * - 键不在白名单、被环境变量覆盖 → `forbidden`（`data.field` 是键，`data.reason` 是 `not_editable` / `env_override`）；
 * - 值的类型或取值不合法、键重复、`changes` 为空 → `invalid`（`data.field` 是键）；
 * - 有放宽类的改动（`TightenOnly` 的键往宽松方向改）而主人确认没通过 → `forbidden`，`data.field` 是第一个放宽的键，
 *   `data.reason` 是 `owner_required`（没带 `password`）/ `owner_password_unset`（节点没有口令）/ `owner_password_untrusted`
 *   （口令是远程设的）/ `owner_backoff`（连续输错太多次，`data.retry_after_ms` 是还要等多久）/ `owner_wrong_password`。
 */
export interface NodeSetConfigParams {
  changes: ConfigChange[];
  /**
   * 返回的 `items` 是否包含全部项（同 [`NodeGetConfigParams::extended`]）。写白名单里的键不受这个标志限制。
   */
  extended?: boolean;
  /**
   * 节点口令，主人确认用。只有放宽类的改动才会校验；没有放宽类的改动时忽略。
   */
  password?: string | null;
}
/**
 * `node.set_enroll_enabled` 参数：写 `[enroll]` 配置。`password: true` 同时解除锁定、失败计数清零。
 */
export interface NodeSetEnrollEnabledParams {
  approval?: boolean | null;
  password?: boolean | null;
}
/**
 * `node.set_enroll_password` 参数。`password` 省略 = 清除。至少 8 个字符（按 Unicode 字符计，NFC 之后）。
 *
 * 经 hub 来的设备（远程）：节点已经有口令时，改 / 清除要带 `current_password`，缺 → `forbidden`
 * （`data.reason = "current_password_required"`），错 → `forbidden`（`owner_wrong_password`），连续错太多次 → `forbidden`
 * （`owner_backoff`，`data.retry_after_ms`）。节点还没有口令时远程可以直接设（设出来的口令 `trusted = false`）。
 * 本机 socket 上的调用方（`anycon passwd`）不需要 `current_password`，设出来的口令 `trusted = true`。
 */
export interface NodeSetEnrollPasswordParams {
  /**
   * 现在的节点口令（远程改 / 清除时必填）。
   */
  current_password?: string | null;
  password?: string | null;
}
/**
 * `node.set_judge_backend` 参数：新建或整体替换 `[judge.backends.<name>]`，字段和 `config.toml` 里的一一对应。
 * 刻意没有 `api_key_env`：远程调用方可以把 `base_url` 指向自己的服务器、再指定本机任意环境变量，daemon 就会把它发出去。
 *
 * - `kind = agent`：`agent` 必填（本节点配置里有的 agent id），`model` / `timeout` 可选；带了 api 专用的字段 → `invalid`。不需要主人确认。
 * - `kind = api`：`format`、`model` 必填；`base_url` 可选（缺省按格式），必须是 `https`；`max_output_tokens` / `effort` / `timeout` 可选。
 *   `api_key` 新建时必填；替换已有的 api 后端时可以省略以沿用已存的密钥，但只有 `format` 和生效的 `base_url` 都没变才行，
 *   否则 `invalid`（`data.field = "api_key"`，`data.reason = "key_required"`）。必须带 `password` 做主人确认。
 *
 * 错误：
 * - `invalid`：参数不合法（`data.field` 是字段名）；`name` 不合法、后端已满 20 个；
 * - `forbidden`：`data.reason = "local_backend"`（已有的同名后端是在机器上定义的）、`env_override`（`judge.backends` 被 `ANYCON_*` 覆盖）；
 *   主人确认没通过时 `data.field = "password"`，`data.reason` 同 `node.set_config`（`owner_required` / `owner_password_unset` /
 *   `owner_password_untrusted` / `owner_backoff`（带 `data.retry_after_ms`）/ `owner_wrong_password`）。
 */
export interface NodeSetJudgeBackendParams {
  /**
   * `kind = agent`：agent id。
   */
  agent?: string | null;
  /**
   * `kind = api`：密钥。只写不读：任何结果、日志、审计、错误里都没有它。
   */
  api_key?: string | null;
  /**
   * `kind = api`：服务地址，必须是 `https`；缺省按格式。
   */
  base_url?: string | null;
  /**
   * 只有 `format = anthropic` 能设。
   */
  effort?: JudgeEffort | null;
  /**
   * `kind = api`：回应格式。
   */
  format?: JudgeApiFormat | null;
  kind: JudgeBackendKind;
  max_output_tokens?: number | null;
  model?: string | null;
  /**
   * 1–40 个字符，`[A-Za-z0-9_-]`。
   */
  name: string;
  /**
   * 节点口令，`kind = api` 时的主人确认。
   */
  password?: string | null;
  /**
   * 时限，如 `"2m"`（10s–60m）。
   */
  timeout?: string | null;
}
export interface NodeStats {
  agent_processes: number;
  db_bytes: number;
  disk_free_bytes: number;
  hub_connected: boolean;
  peers_online: number;
  sessions: SessionCounts;
  uptime_ms: number;
}
export interface SessionCounts {
  ended: number;
  error: number;
  idle: number;
  queued: number;
  running: number;
  waiting_permission: number;
}
/**
 * `node.twin_link_code` 的结果：B 开了一次只接受 Twin 设备的短码配对。
 */
export interface NodeTwinLinkCodeResult {
  /**
   * 16 位短码（`XXXX-XXXX-XXXX-XXXX`）。
   */
  code: string;
  /**
   * 过期时间（10 分钟后）。
   */
  expires_ms: number;
}
/**
 * 更新状态变化时发送，也是 `node.update_check` 的结果。字段缺省表示对应的 `node.info` 中也没有已知更新。
 */
export interface NodeUpdateChanged {
  update: NodeUpdateStatus;
  update_available?: NodeUpdateAvailable | null;
}
/**
 * `kind = notify` 的 body（msgpack）。`category` 是外层唯一有语义的明文字段。
 */
export interface NotifyBody {
  category: NotifyCategory;
  /**
   * Noise 密文详情，base64。客户端解密后得到 [`crate::NotifyDetail`]。
   */
  detail?: string | null;
  /**
   * 会话 id，明文。随机不透明串，只用于客户端点开通知后直达。
   */
  session_id?: string | null;
}
/**
 * 通知的密文详情（JSON，解密后）。
 */
export interface NotifyDetail {
  body: string;
  session_id: string;
  title: string;
}
/**
 * `pair.ack`：握手完成且 `PairDone` 之后，daemon 经新建立的 Noise 传输发给 joiner 的第一条通知。
 * joiner 校验 `peer_id == 自己的正式 id`、`node_id == PairDone.peer` 后才落盘节点。
 */
export interface PairAck {
  /**
   * daemon 静态公钥指纹（joiner 可与握手得到的对比）。
   */
  fingerprint: string;
  name: string;
  /**
   * daemon 的正式 device id。
   */
  node_id: string;
  /**
   * hub 告诉 daemon 的 joiner 正式 id。
   */
  peer_id: string;
  version: string;
}
export interface PermissionListParams {
  session_id?: string | null;
}
export interface PermissionListResult {
  requests: PermissionRequest[];
}
/**
 * `permission.request` 通知 / `permission.list` 的元素。
 */
export interface PermissionRequest {
  created_at_ms: number;
  detail: PermissionDetail;
  expires_at_ms?: number | null;
  kind: PermissionKind;
  options: PermissionOption[];
  request_id: string;
  session_id: string;
  title: string;
}
export interface PermissionResolved {
  by_device: string;
  option_id?: string | null;
  request_id: string;
  session_id: string;
}
export interface PermissionRespondParams {
  /**
   * kind = question：`{ [question_id]: value }`，value 是字符串或字符串数组。
   */
  answers?: {
    [k: string]: unknown;
  } | null;
  message?: string | null;
  /**
   * kind = question 时可空。
   */
  option_id?: string | null;
  request_id: string;
}
/**
 * `preview.ports.blocked` 的一项。
 */
export interface PreviewBlockedPort {
  pid?: number | null;
  port: number;
  /**
   * 进程名（可执行文件名，不含参数）。
   */
  process?: string | null;
}
/**
 * `preview.close` 参数：作废这个 label 的全部票据，断开它的全部隧道。
 */
export interface PreviewCloseParams {
  label: string;
}
/**
 * 隧道 `GOAWAY` 帧的载荷（msgpack，只有 daemon 发，stream 0）：daemon 要关掉这条隧道，之后不再处理它的帧。
 */
export interface PreviewGoaway {
  code: PreviewGoawayCode;
  message?: string | null;
}
/**
 * 隧道握手第二条消息（daemon → 预览页）的 payload，JSON。到这一条预览页才确认对端持有票据、是钉住的 daemon。
 */
export interface PreviewHello {
  /**
   * 目录票据的目录。
   */
  dir?: string | null;
  expires_at_ms: number;
  /**
   * 票据的目标，和 [`PreviewLaunch`] 里的一致才算连对了：端口票据给 `port`，目录票据给 `dir`。
   */
  port?: number | null;
  session_id?: string | null;
}
/**
 * `preview.list` 的一项：一张未过期的票据。
 */
export interface PreviewInfo {
  created_at_ms: number;
  /**
   * 签发这张票据的设备。
   */
  created_by: string;
  created_by_name: string;
  /**
   * 目录票据的目录。
   */
  dir?: string | null;
  expires_at_ms: number;
  label: string;
  /**
   * 端口票据的端口。和 `dir` 正好有一个。
   */
  port?: number | null;
  session_id?: string | null;
  ticket_id: string;
  /**
   * 此刻用这张票据建立的隧道数。
   */
  tunnels: number;
}
/**
 * 预览页的启动参数。Web UI 把它序列化成 JSON、再 base64url（无填充），放进
 * `<预览 origin>/__anycon/enter#<…>` 的 fragment（浏览器不会把 fragment 发给 hub）。引导页读出后存进预览 origin 的
 * IndexedDB，立即从地址栏抹掉。
 */
export interface PreviewLaunch {
  /**
   * 目录票据的目录。
   */
  dir?: string | null;
  /**
   * 票据和令牌里较早的那个过期时间。
   */
  expires_at_ms: number;
  label: string;
  /**
   * daemon 的设备 id。
   */
  node: string;
  /**
   * daemon 的 Noise 静态公钥，64 个小写 hex。预览页用它做 NK 握手（钉住 daemon）。
   */
  node_public: string;
  /**
   * 打开后先导航到的路径（以 `/` 开头，可带查询串）。
   */
  path: string;
  /**
   * 票据的目标：端口或目录，正好有一个（取自 `preview.open` 的结果）。
   */
  port?: number | null;
  psk: string;
  ticket_id: string;
  /**
   * hub 签发的预览令牌（`POST /api/preview/tokens`），预览连接凭它向 hub 认证。
   */
  token: string;
  /**
   * 格式版本，目前是 1。
   */
  v: number;
}
export interface PreviewListResult {
  previews: PreviewInfo[];
}
/**
 * `preview.open` 参数：为本机端口 `port` 或目录 `dir` 签发一张预览票据，两者正好给一个。
 */
export interface PreviewOpenParams {
  /**
   * 目录预览（ADR-62，spec/daemon.md § 19.6）：项目名（`fs.list` 路径的第一段，关联项目也是它的名字），
   * 或 `.scratch`（全部 scratch 会话的工作目录）。要 `capabilities.preview_dir`。
   */
  dir?: string | null;
  /**
   * 本机端口（dev server）。
   */
  port?: number | null;
  /**
   * 从哪个会话发起（只用于界面展示和审计；端口是否允许不看它，见 spec/daemon.md § 19.3）。
   */
  session_id?: string | null;
}
/**
 * `preview.open` 结果。`psk` 是票据的密钥，只交给预览页（放进 [`PreviewLaunch`]），不要写日志、不要发给 hub。
 */
export interface PreviewOpenResult {
  /**
   * 目录票据的目录（daemon 规整过的写法，预览页的启动参数用这个值）。
   */
  dir?: string | null;
  expires_at_ms: number;
  /**
   * 这个端口 / 目录固定的预览 label（26 位小写 base32），预览 origin 是 `<label>.<预览域名>`。
   */
  label: string;
  /**
   * 端口票据的端口。和 `dir` 正好有一个。
   */
  port?: number | null;
  /**
   * 票据密钥，64 个小写 hex（32 字节），Noise PSK。
   */
  psk: string;
  session_id?: string | null;
  /**
   * 票据 id，32 个小写 hex（16 字节）。
   */
  ticket_id: string;
}
export interface PreviewPort {
  pid?: number | null;
  port: number;
  /**
   * 进程名（可执行文件名，不含参数）。
   */
  process?: string | null;
  session_id?: string | null;
  source: PreviewPortSource;
}
/**
 * `preview.ports` 参数。带 `session_id` 只列这个会话的端口（外加配置里允许的端口）。
 */
export interface PreviewPortsParams {
  /**
   * 同时列出现在不能预览的本机监听端口（结果的 `blocked`）。带 `session_id` 时忽略。
   */
  include_blocked?: boolean;
  session_id?: string | null;
}
export interface PreviewPortsResult {
  /**
   * 请求带了 `include_blocked` 时给出：绑在回环 / 通配地址上、按端口策略现在不能预览的监听端口（含混合归属的端口），
   * 按端口排序，最多 200 个；探测不可用时是空数组。不带 `include_blocked` 时没有这个字段。
   * 用 `preview.set_port_allowed` 把其中的端口加进 `preview.allow_ports`。
   */
  blocked?: PreviewBlockedPort[] | null;
  detection: PreviewDetection;
  ports: PreviewPort[];
}
/**
 * 隧道 `REQUEST` 帧的载荷（msgpack，字段名为键）。
 */
export interface PreviewRequestHead {
  /**
   * 请求头，按原顺序，名字小写。`cookie` 来自预览页自己的 cookie jar；daemon 转发前改写哪些头见
   * spec/daemon.md § 19.5。
   */
  headers: [string, string][];
  method: string;
  /**
   * 以 `/` 开头，可带查询串；不含 scheme 和主机。
   */
  path: string;
  /**
   * `true`：这是一个 WebSocket 升级请求（`method` 为 `GET`，子协议在 `sec-websocket-protocol` 头里）。
   */
  websocket?: boolean;
}
/**
 * 隧道 `RESET` 帧的载荷（msgpack）：终止这个 stream 的两个方向。
 */
export interface PreviewReset {
  code: PreviewResetCode;
  message?: string | null;
}
/**
 * 隧道 `RESPONSE` 帧的载荷（msgpack）。WebSocket 流里 `status = 101` 表示升级成功，其他状态码表示被拒，
 * 后面跟普通响应体。
 */
export interface PreviewResponseHead {
  encoding?: PreviewBodyEncoding & string;
  headers: [string, string][];
  status: number;
}
/**
 * `preview.set_port_allowed` 参数：把 `port` 加进（`allowed = true`）/ 移出 `preview.allow_ports`。
 * 端口不在 1–65535、是本机 hub 的端口、加进去会超过 64 个 → `invalid`（`data.field = "port"`）；
 * `preview.allow_ports` 被 `ANYCON_*` 环境变量覆盖 → `forbidden`（`data.reason = "env_override"`）。
 * 已经在 / 本来就不在名单里是成功的空操作（不写文件、不进审计）。
 */
export interface PreviewSetPortAllowedParams {
  allowed: boolean;
  /**
   * 用 32 位整数收：超出范围的值回 `invalid` 而不是解析失败。
   */
  port: number;
}
/**
 * `preview.set_port_allowed` 结果：写入之后 `preview.allow_ports` 的内容，升序。
 */
export interface PreviewSetPortAllowedResult {
  allow_ports: number[];
}
/**
 * 一个项目 = 某个 workspace 根目录下的一个一级子文件夹，或一个关联的本机目录（`kind = linked`）。
 * 元数据全部推导；只有「关联了哪些目录」存在 daemon 的库里。
 */
export interface Project {
  active_sessions: number;
  git?: GitMeta | null;
  /**
   * git 元数据还在算（daemon 冷缓存时前台等待超时）：这时 `git` 为空，**不代表不是 git 项目**。
   * 算完之后 daemon 发 `workspace.changed { updated }`，客户端重新 `workspace.list`。
   */
  git_pending?: boolean;
  /**
   * 缺省 `folder`。
   */
  kind?: ProjectKind & string;
  /**
   * 关联的目录已经不在了（被移走、删除，或外接盘没挂上）。只有 `linked` 会是 true；
   * 这时 `git` 为空、`modified_at_ms` 为 0，不能在里面新建会话，客户端应提供「解除关联」。
   */
  missing?: boolean;
  modified_at_ms: number;
  /**
   * 项目名。所有 workspace 根下的项目和关联的项目共用一个命名空间，客户端的所有操作都用它。
   */
  name: string;
  /**
   * 绝对路径，仅展示用。
   */
  path: string;
  /**
   * 文件夹项目所在的 workspace 根（canonical 绝对路径，等于 `node.info.workspace_roots` 里的某一项的 `path`）；
   * 关联项目没有。老版本的 daemon 不给，客户端当作主根。
   */
  root?: string | null;
}
export interface GitMeta {
  branch?: string | null;
  dirty: boolean;
  remote?: string | null;
  /**
   * 能给这个项目的会话开 worktree：项目目录就是仓库顶层（不是仓库里的子目录），并且至少有一个提交
   * （ADR-34）。为 false 时客户端不提供「新 worktree」。
   */
  worktree_ready?: boolean;
}
/**
 * 第一条消息的一段。整条消息是各段的 `text` 按顺序用一个空行（`"\n\n"`）连起来。
 */
export interface PromptSegment {
  kind: PromptSegmentKind;
  text: string;
}
/**
 * `gh pr view` 的摘要。
 */
export interface PullRequestInfo {
  /**
   * PR 的目标分支。
   */
  base_branch: string;
  checks_failed: number;
  /**
   * CI 检查：通过 / 失败 / 进行中的数量。
   */
  checks_passed: number;
  checks_pending: number;
  number: number;
  state: PullRequestState;
  title: string;
  url: string;
}
/**
 * `todo.state_changed` 通知：一个模板的状态被写、删或清空了。只有模板 id 和条数，不带键和值；客户端要看内容就 `todo.state_list`。
 */
export interface RepeatStateChanged {
  count: number;
  /**
   * 模板的 id。
   */
  id: string;
}
/**
 * `todo.state_clear`：清空这个模板的全部状态。只由人调用。
 */
export interface RepeatStateClearParams {
  /**
   * 带了 `true` → `forbidden`（同自报 `mcp` 的连接）。
   */
  agent?: boolean | null;
  id: string;
}
export interface RepeatStateClearResult {
  removed: number;
  template_id: string;
}
/**
 * `todo.state_delete`：删一个键；没存着也不是错。
 */
export interface RepeatStateDeleteParams {
  agent?: boolean | null;
  id: string;
  key: string;
  origin_session?: string | null;
}
export interface RepeatStateDeleteResult {
  count: number;
  /**
   * 这个键原来存着。
   */
  deleted: boolean;
  template_id: string;
}
/**
 * 状态里的一条。
 */
export interface RepeatStateEntry {
  /**
   * 非空，≤ 200 字节，不含控制字符和 U+2028 / U+2029。
   */
  key: string;
  /**
   * ≤ 1 KiB，可以是空串。
   */
  value: string;
  /**
   * 最近一次写这个键的时间。
   */
  written_ms: number;
}
/**
 * `todo.state_get`。
 */
export interface RepeatStateGetParams {
  /**
   * 调用方自报「这是 agent」（同 `todo.add`）。
   */
  agent?: boolean | null;
  /**
   * 模板或它复制出来的某一项。
   */
  id: string;
  key: string;
  /**
   * 调用来自哪个会话（CLI 读 `ANYCON_SESSION_ID`）。这个会话存在时，daemon 核对它是从这个模板的某次复制派出的，不是 → `forbidden`。
   */
  origin_session?: string | null;
}
export interface RepeatStateGetResult {
  /**
   * 没存着这个键时没有。
   */
  entry?: RepeatStateEntry | null;
  /**
   * 状态所属的模板。
   */
  template_id: string;
}
/**
 * `todo.state_list`：按键（按字节）从小到大翻页。
 */
export interface RepeatStateListParams {
  /**
   * 只列排在这个键后面的（翻页：上一页最后一条的 `key`）。
   */
  after?: string | null;
  agent?: boolean | null;
  id: string;
  /**
   * 缺省 200，上限 1000（0 按 1）。
   */
  limit?: number | null;
  origin_session?: string | null;
  /**
   * 只列以它开头的键。
   */
  prefix?: string | null;
}
export interface RepeatStateListResult {
  entries: RepeatStateEntry[];
  has_more: boolean;
  /**
   * 匹配 `prefix` 的条数（没给 `prefix` 时等于 `total`）。
   */
  matched: number;
  template_id: string;
  /**
   * 这个模板的总条数（不看 `prefix`）。
   */
  total: number;
}
/**
 * `todo.state_set`：写一个键（已有就覆盖）。满 2 000 条时淘汰最久没被写过的。
 */
export interface RepeatStateSetParams {
  agent?: boolean | null;
  id: string;
  key: string;
  origin_session?: string | null;
  /**
   * 缺省空串。
   */
  value?: string;
}
export interface RepeatStateSetResult {
  /**
   * 写完之后的条数。
   */
  count: number;
  /**
   * 为了不超过上限淘汰了几条（最久没被写过的）。
   */
  evicted?: number;
  template_id: string;
}
/**
 * `todo.state_unseen`：给一组键，返回其中没存着的。
 */
export interface RepeatStateUnseenParams {
  agent?: boolean | null;
  id: string;
  /**
   * 最多 2 000 个；每个的校验同 `key`。
   */
  keys: string[];
  origin_session?: string | null;
}
export interface RepeatStateUnseenResult {
  template_id: string;
  /**
   * 按请求里的顺序，去重。
   */
  unseen: string[];
}
export interface RpcError {
  code: number;
  data?: RpcErrorData | null;
  message: string;
}
export interface RpcErrorData {
  /**
   * 规则超出注入的字数上限（`rule.add` / `rule.update` 的 `invalid`，`reason = "over_budget"`）时，这次改动之后一个会话拿到的
   * 规则文字的字节数，和上限（`cap`）。
   */
  bytes?: number | null;
  cap?: number | null;
  code: ErrorCode;
  /**
   * `invalid_settings` 时的字段名等补充信息。
   */
  field?: string | null;
  /**
   * `flow.start` 的返工被拒、`reason = "moved"` 时（§ 30.6「返工」），交付现在所在的提交。
   */
  head?: string | null;
  /**
   * 被拒的 `flow.put` 的全部校验错误（`data.reason` 只是第一个的 `code`）。
   */
  issues?: FlowIssue[];
  limit?: number | null;
  /**
   * 错误涉及的名字列表，例如 `flow.start` 所缺的检查命令名（§ 30.6）。
   */
  names?: string[];
  /**
   * 文件恢复失败后，工作目录可能已部分恢复。
   */
  partial?: boolean | null;
  reason?: string | null;
  retry_after_ms?: number | null;
  /**
   * 文件已完整恢复，但对话回退失败时，记录成功执行的范围。
   */
  rewind_result?: SessionRewindResult | null;
  /**
   * `reason = "run_active"` 时（`flow.start` 开始运行被拒、`todo.update` 把这一项交给 Twin 被拒、`todo.update` / `todo.delete` 的
   * `if_active_run` 不满足），这一项上还没结束的那次运行的 id。
   */
  run_id?: string | null;
  /**
   * `session.import` 接管被拒（`already_imported`）时，当前占用原生会话的会话 id。
   */
  session_id?: string | null;
  /**
   * 指向另一项清单项：`todo.repeat_now` 被拒（`reason = "previous_open"`）时，还没关闭的那一份复制出来的项的 id。
   */
  todo_id?: string | null;
  /**
   * 带条件的写被拒（`todo.delete` 的 `if_updated_ms` 对不上，`reason = "changed"`）时，那一项现在的 `updated_ms`。
   */
  updated_ms?: number | null;
  /**
   * 判断后端当天已经使用的次数与每日上限（reason = budget）。
   */
  used?: number | null;
}
export interface SessionRewindResult {
  conversation: boolean;
  files: boolean;
  seq: number;
  to_seq: number;
}
export interface RpcRequest {
  id: RpcId;
  jsonrpc: string;
  method: string;
  params?: unknown;
}
export interface RpcNotification {
  jsonrpc: string;
  method: string;
  params?: unknown;
}
export interface RpcResponse {
  error?: RpcError | null;
  id: RpcId;
  jsonrpc: string;
  result?: unknown;
}
export interface Rule {
  created_ms: number;
  /**
   * 客户端生成的小写带连字符的 UUID；`rule.add` 按它幂等。
   */
  id: string;
  /**
   * 最近一次被注入某个会话；改它不动 `updated_ms`，也不发 `rule.changed`。
   */
  last_injected_ms?: number | null;
  /**
   * 最近一次被分拣的决定引用、并且这个决定被执行；改它不动 `updated_ms`，也不发 `rule.changed`（§ 26.10）。
   */
  last_referenced_ms?: number | null;
  /**
   * 只进这个项目的会话；缺省 = 这个节点上所有项目的会话。
   */
  project?: string | null;
  source: RuleSource;
  /**
   * 过期：生效的规则 60 天里没被注入也没被引用，daemon 标上它。过期的规则仍是 `active`，但不注入、不计字数预算；
   * 只有人能用 `rule.update { stale: false }` 恢复（docs/spec/daemon.md § 23.2、§ 26.10）。缺省 `false`。
   */
  stale?: boolean;
  status: RuleStatus;
  sync: RuleSync;
  /**
   * 1–600 个 Unicode 码点，可以多行；除换行外不含控制字符，不含 U+2028 / U+2029。
   */
  text: string;
  /**
   * 每次真正的修改严格递增，也是版本号（`if_updated_ms`）。
   */
  updated_ms: number;
}
export interface RuleSource {
  /**
   * 经 hub 来的调用带上发起设备的 id（daemon 填）。
   */
  device_id?: string | null;
  kind: RuleSourceKind;
  /**
   * `answer`：出自哪个权限请求或提问。
   */
  request_id?: string | null;
  /**
   * `extracted`：出自会话的哪个事件。
   */
  seq?: number | null;
  /**
   * `answer` / `extracted`：规则出自哪个会话。
   */
  session_id?: string | null;
}
export interface RuleAddParams {
  /**
   * 调用方自报「这是 agent 写的」：状态强制为 `pending`，来源强制为 `agent`。只会让这条规则更不被信任，所以不需要校验。
   */
  agent?: boolean | null;
  /**
   * UUID。已经存在时原样返回已有的那一条（幂等）。
   */
  id: string;
  /**
   * 这条规则是哪个会话里的 agent 提的；只在这条规则记成 agent 写的、并且这个会话存在时才记（同 `todo.add` 的 `origin_session`）。
   */
  origin_session?: string | null;
  project?: string | null;
  /**
   * 缺省 `{ kind: manual }`。
   */
  source?: RuleAddSource | null;
  /**
   * 缺省 `active`。
   */
  status?: RuleAddStatus | null;
  /**
   * 缺省 `node`；agent 写入强制为 `node`。
   */
  sync?: RuleSync | null;
  text: string;
}
export interface RuleAddSource {
  kind: RuleAddSourceKind;
  request_id?: string | null;
  session_id?: string | null;
}
/**
 * 注入的字数预算（docs/spec/daemon.md § 23.4）：字节数按**生效**的规则算，不受 `rule.list` 的过滤条件影响。
 */
export interface RuleBudget {
  /**
   * 一个会话拿到的规则文字（含模板）的字节上限。
   */
  cap: number;
  /**
   * 模板的开头加上全节点生效规则的字节数；一条生效的规则都没有时是 0。一个会话拿到的文字是它加上这个会话的项目的 `projects[项目]`
   * （没有项目规则的会话就是它自己）。只有项目规则生效时，它只是模板的开头。
   */
  node_bytes: number;
  /**
   * 每个项目的生效规则的字节数（不含 `node_bytes`），键是项目名。一个这个项目的会话拿到的文字是 `node_bytes + projects[项目]`。
   */
  projects: {
    [k: string]: number;
  };
}
/**
 * `rule.changed` 通知：新建、修改、删除后发给所有在线客户端（包括发起的那一台）。`last_injected_ms` 的变化不通知。
 */
export interface RuleChanged {
  deleted?: boolean;
  id: string;
  /**
   * `deleted = true` 时没有。
   */
  rule?: Rule | null;
}
/**
 * `rule.delete`：`if_updated_ms` 的语义同 `rule.update`。
 */
export interface RuleDeleteParams {
  id: string;
  if_updated_ms?: number | null;
}
export interface RuleExtractDone {
  run: ExtractRun;
}
export interface ExtractRun {
  added: string[];
  backend: string;
  device_id?: string | null;
  dropped: ExtractDropped;
  error?: JudgeError | null;
  finished_ms?: number | null;
  from_seq: number;
  id: string;
  points: number;
  session_id: string;
  started_ms: number;
  status: ExtractRunStatus;
  to_seq: number;
  trigger: ExtractTrigger;
  usage?: JudgeUsage | null;
}
export interface ExtractDropped {
  duplicate: number;
  full: number;
  invalid: number;
}
export interface JudgeUsage {
  cost_usd?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
}
export interface RuleExtractParams {
  session_id: string;
}
export interface RuleExtractResult {
  points: number;
  run?: ExtractRun | null;
}
export interface RuleExtractRunsParams {
  limit?: number | null;
  session_id?: string | null;
}
export interface RuleExtractRunsResult {
  daily_calls: number;
  runs: ExtractRun[];
  used_today: number;
}
export interface RuleListParams {
  /**
   * 只给 `project` 等于它的规则（去掉首尾空白后比较；不含全节点规则）。
   */
  project?: string | null;
  /**
   * 只给这个状态的规则。
   */
  status?: RuleStatus | null;
}
export interface RuleListResult {
  budget: RuleBudget;
  /**
   * 按 `created_ms` 从早到晚（同一毫秒的按写入先后）。
   */
  rules: Rule[];
}
export interface RulePreviewParams {
  /**
   * 缺省：不属于任何项目的会话（只有全节点规则）。
   */
  project?: string | null;
}
/**
 * `rule.preview`：现在开一个这个项目的会话会注入的那段文字，和它用到的规则。只读。
 */
export interface RulePreviewResult {
  /**
   * `text` 的 UTF-8 字节数。
   */
  bytes: number;
  /**
   * 写进 `text` 的规则，按它们在 `text` 里的顺序。
   */
  rule_ids: string[];
  /**
   * 没有生效的规则时为空串。
   */
  text: string;
}
export interface RuleUpdateParams {
  /**
   * 要清空的可选字段，在合并之后生效。
   */
  clear?: ClearableRuleField[];
  id: string;
  /**
   * 给了而和这条规则现在的 `updated_ms` 不同：什么都不改，`invalid`（`data.reason = "changed"`，`data.updated_ms` 是现在的值）。
   */
  if_updated_ms?: number | null;
  project?: string | null;
  /**
   * 只能给 `false`：恢复一条过期的规则（和「变成生效」一样过字数检查）。给 `true` → `invalid`（`data.field = "stale"`）。
   */
  stale?: boolean | null;
  status?: RuleStatus | null;
  /**
   * 同组范围仅接受全节点、非待确认的规则。
   */
  sync?: RuleSync | null;
  text?: string | null;
}
/**
 * `session.archive`。没有 worktree 的会话只看 `session_id`。
 */
export interface SessionArchiveParams {
  session_id: string;
  worktree?: WorktreeDisposal & string;
}
/**
 * `session.changed` 通知：列表级变化，发给所有在线客户端。
 */
export interface SessionChanged {
  archived?: boolean;
  /**
   * 同 [`SessionSummary::background_tasks`]。
   */
  background_tasks?: number;
  /**
   * 会话被删除。
   */
  deleted?: boolean;
  /**
   * 同 [`SessionSummary::follow_up`]。
   */
  follow_up?: boolean;
  /**
   * 这条 `session.changed` 是 daemon 因为发了 `follow_up` 通知、消费了 `follow_up` 标记而发的：
   * 会话刚完成，标记已清成 false。只有这一种情况为 true（出错清标记、`session.set_marks` 都不带）；
   * 它是一次性的事件信号，客户端不存进会话摘要。
   */
  follow_up_fired?: boolean;
  last_seq: number;
  pending_permissions: number;
  /**
   * 同 [`SessionSummary::read_seq`]。
   */
  read_seq?: number;
  session_id: string;
  status: SessionStatus;
  title: string;
  updated_at_ms: number;
  /**
   * worktree 的当前状态（会话有 worktree 时）。
   */
  worktree?: SessionWorktree | null;
}
export interface SessionCreateParams {
  agent: string;
  /**
   * 第一条消息的附件（`blob.put_end` 的结果）。agent 原生收的 mime（`capabilities.attachments`）交给 adapter，
   * 其余落到会话工作目录、路径写在交给 agent 的文字里（ADR-44）。
   */
  attachments?: AttachmentRef[];
  /**
   * 第一条消息的客户端 id（幂等），有 `prompt` 或 `attachments` 时必填。
   */
  message_id?: string | null;
  /**
   * 发起这次创建的会话：agent 在自己的会话里建新会话时带上（`anycon new` 和 MCP `create_session` 读 `ANYCON_SESSION_ID`）。
   * 本节点有这个会话时记在新会话上（`SessionSummary::origin_session`），没有就丢掉这个字段、照常创建。
   * 只是调用方自报的归属标注，不影响新会话的行为和权限。
   */
  origin_session?: string | null;
  /**
   * 空 = scratch。
   */
  project?: string | null;
  /**
   * 有则创建后立即发送第一条消息（`prompt` 为空但带了 `attachments` 时也发，内容为空串）。
   */
  prompt?: string | null;
  settings?: SessionSettings;
  /**
   * 在哪里工作；缺省 = `local`（ADR-34）。
   */
  workspace?: SessionWorkspace | null;
}
/**
 * `session.delete`。
 */
export interface SessionDeleteParams {
  /**
   * 同时删掉 worktree 的分支（`git branch -D`），分支上没合并的提交会丢。只有 worktree 也被删掉时才生效。
   */
  delete_branch?: boolean;
  session_id: string;
  worktree?: WorktreeDisposal & string;
}
/**
 * `session.diff`：只读。不带 `path` 时只给文件列表和行数；带 `path` 时只给那一个文件，附 unified diff。
 */
export interface SessionDiffParams {
  against?: DiffAgainst & string;
  /**
   * 仓库内的相对路径（`DiffFile.path`）。
   */
  path?: string | null;
  session_id: string;
}
export interface SessionDiffResult {
  files: DiffFile[];
  /**
   * 比较的起点提交（merge-base 或 HEAD）。
   */
  from_sha: string;
  /**
   * 改动的文件超过 1000 个时只给前 1000 个。
   */
  truncated?: boolean;
}
export interface SessionEvent {
  event: Event;
  /**
   * 会话内单调递增，持久化，用于增量拉取。
   */
  seq: number;
  session_id: string;
  ts_ms: number;
  turn_id?: number | null;
}
/**
 * 会话在流程运行里的位置：运行 id、执行序号和节点 id。
 */
export interface SessionFlowRun {
  node: string;
  run_id: string;
  seq: number;
}
/**
 * `session.fork_check`：分叉现在能不能做。只读，`session.fork` 提交时重新校验。
 */
export interface SessionForkCheckParams {
  /**
   * 同 `session.fork` 的 `at_turn`。
   */
  at_turn?: number | null;
  session_id: string;
}
export interface SessionForkCheckResult {
  available: boolean;
  /**
   * 不可用的原因：`busy`、`unsupported`、`no_agent_session`、`no_fork_point`、`already_rewound`；之后可能多出新的值。
   */
  reason?: string | null;
}
export interface SessionForkParams {
  /**
   * 从源会话这一轮结束时的对话分叉（daemon 在这一轮结束时记下的分叉点）；缺省是源会话末尾。
   * 只固定对话，工作位置仍是现在的状态。`node.info.capabilities.session_fork_at_turn` 为 true 时可用。
   */
  at_turn?: number | null;
  attachments?: AttachmentRef[];
  /**
   * 在合并后清除指定设置，规则同 `session.set_settings`。
   */
  clear?: ClearableSetting[];
  message_id?: string | null;
  /**
   * 可选的第一条消息，语义和 `session.create` 一样。
   */
  prompt?: string | null;
  session_id: string;
  /**
   * 相对源会话设置的增量覆盖。
   */
  settings?: SessionSettings | null;
  /**
   * 缺省沿用源会话的工作位置类型。
   */
  workspace?: SessionWorkspace | null;
}
/**
 * 会话工作目录的 git 状态。worktree 会话相对 base；在项目目录里工作的会话没有 base 相关字段。
 */
export interface SessionGitStatus {
  /**
   * 本分支有、base 没有的提交数。
   */
  ahead?: number | null;
  /**
   * worktree 会话的 base（同 `SessionWorktree.base`）。
   */
  base?: string | null;
  /**
   * base 现在解析到的提交；base 已经不存在时退回创建时的提交。
   */
  base_sha?: string | null;
  /**
   * base 有、本分支还没有的提交数。
   */
  behind?: number | null;
  /**
   * 当前分支；detached 时为空。
   */
  branch?: string | null;
  /**
   * 有冲突、还没解决的文件数。
   */
  conflicts: number;
  head_sha: string;
  /**
   * 正在合并（`MERGE_HEAD` 存在）。
   */
  merging?: boolean;
  pr?: PullRequestInfo | null;
  /**
   * 要了 PR 但拿不到时的原因：`gh_not_installed` / `gh_not_authenticated` / `no_remote` / `no_pr` / `error`。
   */
  pr_error?: string | null;
  /**
   * 未提交的文件数（已暂存 + 未暂存 + 未跟踪）。
   */
  uncommitted: number;
  /**
   * 有上游时，本地还没推送的提交数。
   */
  unpushed?: number | null;
  /**
   * 上游分支（`origin/anycon/fix-login`）；没推送过为空。
   */
  upstream?: string | null;
}
/**
 * `session.git_status`。
 */
export interface SessionGitStatusParams {
  /**
   * 同时用 `gh` 查这条分支的 PR（要联网，约 1–3 秒）。没装 / 没登录 `gh`、没有远端时 `pr` 为空、`pr_error` 说明原因。
   */
  include_pr?: boolean;
  session_id: string;
}
export interface SessionHistoryParams {
  /**
   * 返回 seq > after_seq 的事件。
   */
  after_seq?: number;
  /**
   * 为 true 时返回 seq < before_seq 的最近 limit 条（向上翻页）。
   */
  before_seq?: number | null;
  /**
   * 默认 200，上限 1000。
   */
  limit?: number | null;
  rewind_events?: boolean;
  session_id: string;
}
export interface SessionHistoryResult {
  events: SessionEvent[];
  has_more: boolean;
}
export interface SessionIdParams {
  session_id: string;
}
export interface SessionImportListParams {
  agent: string;
  cursor?: string | null;
  limit?: number | null;
  project: string;
}
export interface SessionImportListResult {
  next_cursor?: string | null;
  sessions: NativeSession[];
}
export interface NativeSession {
  agent_session_id: string;
  created_ms?: number | null;
  imported_session_id?: string | null;
  preview?: string | null;
  title?: string | null;
  /**
   * 原生记录没有更新时间时为 0。
   */
  updated_ms: number;
}
export interface SessionImportParams {
  agent: string;
  agent_session_id: string;
  /**
   * 缺省为接管。副本在第一次发送时分叉。
   */
  copy?: boolean;
  project: string;
  settings?: SessionSettings | null;
}
export interface SessionListParams {
  include_archived?: boolean;
  limit?: number | null;
  project?: string | null;
}
export interface SessionListResult {
  sessions: SessionSummary[];
}
export interface SessionSummary {
  agent: string;
  /**
   * agent 自己的会话 id（Claude Code session_id 等），诊断用。
   */
  agent_session_id?: string | null;
  archived?: boolean;
  /**
   * agent 进程里还在跑的后台任务数（Claude Code 的后台 subagent、后台命令）。主 turn 结束后它们可能还在干活，
   * 期间 daemon 不按 `idle_timeout` 回收进程（docs/spec/daemon.md § 7.3）。只反映 daemon 内存里的当前状态，不进事件流。
   */
  background_tasks?: number;
  created_at_ms: number;
  /**
   * 会话属于哪次流程运行的哪一步（docs/spec/daemon.md § 30）。只在创建时写，之后不变；只是标识，不含任何内容。
   */
  flow_run?: SessionFlowRun | null;
  /**
   * 用户标了「待处理」（docs/spec/web.md § 4.6.1）。纯标注，不影响会话的行为；只能由 `session.set_marks` 改，
   * 改它不动 `updated_at_ms`。
   */
  follow_up?: boolean;
  /**
   * 分叉时的源会话和事件水位；源会话删除后仍保留。
   */
  forked_from?: SessionForkSource | null;
  id: string;
  /**
   * 原生会话导入的来源；不代表当前的续接句柄。
   */
  imported_from?: SessionImportSource | null;
  /**
   * 最后一个事件的 seq；客户端据此决定要不要拉增量。
   */
  last_seq: number;
  /**
   * 创建它的会话（`SessionCreateParams::origin_session` 被记下时给出）。只在创建时写，之后不变；那个会话被删除后原样留着，
   * 客户端按没有父会话处理。分叉出来的会话不继承。
   */
  origin_session?: string | null;
  pending_permissions: number;
  /**
   * 最后一条消息摘要（列表展示）。
   */
  preview?: string | null;
  /**
   * 空 = scratch 会话。
   */
  project?: string | null;
  /**
   * 排队位置（status = queued 时）。
   */
  queue_position?: number | null;
  /**
   * 已读水位：用户已经看到的最大 seq（取最大值，只增不减；`session.mark_read` 改）。会话不在运行、且 `last_seq` 大于它时
   * 客户端显示未读。改它不动 `updated_at_ms`。
   */
  read_seq?: number;
  settings: SessionSettings;
  status: SessionStatus;
  title: string;
  /**
   * 会话从哪一项派出（`todo.dispatch`，docs/spec/daemon.md § 22.3）。这一项被删除后原样留着，客户端按「来源已删除」显示。
   */
  todo_id?: string | null;
  updated_at_ms: number;
  usage?: UsageTotals;
  /**
   * 会话在 anycon 建的 worktree 里工作时给出（ADR-34）；在项目目录本身工作时为空。
   */
  worktree?: SessionWorktree | null;
}
/**
 * 分叉时源会话的历史边界（含 seq）。
 */
export interface SessionForkSource {
  seq: number;
  session_id: string;
}
/**
 * 原生会话导入时的来源。
 */
export interface SessionImportSource {
  agent_session_id: string;
  at_ms: number;
  copy: boolean;
}
export interface UsageTotals {
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_usd?: number | null;
  input_tokens: number;
  output_tokens: number;
  turns: number;
}
/**
 * `session.mark_read`：客户端已经把会话显示到 `seq`。daemon 取 `max(现有水位, min(seq, last_seq))`，所以重复、乱序都无害。
 */
export interface SessionMarkReadParams {
  seq: number;
  session_id: string;
}
export interface SessionPromoteParams {
  /**
   * 新项目名。
   */
  name: string;
  session_id: string;
}
/**
 * `session.read_file`：读会话里一次「读文件」调用（`tool_call.category = file_read`）读的那个文件，给 Web 在调用那一行下面显示。
 * 客户端只给调用的 id，路径由 daemon 从自己存的事件里取；只认已经成功结束的调用，只回图片和文本
 * （docs/spec/daemon.md § 16）。结果是 [`crate::FsReadResult`]，两种 `encoding` 的语义和 `fs.read` 一样。
 */
export interface SessionReadFileParams {
  /**
   * 缺省 `text`。`base64` 只给图片（PNG / JPEG / GIF / WebP，按文件头判断），别的文件是 `invalid`（`data.reason = "unsupported_type"`）。
   */
  encoding?: FsReadEncoding & string;
  /**
   * 同 `FsReadParams.max_bytes`。
   */
  max_bytes?: number | null;
  /**
   * 同 `FsReadParams.offset`：只有 `encoding = base64` 能用。
   */
  offset?: number;
  session_id: string;
  /**
   * `tool_call.id`。
   */
  tool_call_id: string;
}
export interface SessionRenameParams {
  session_id: string;
  title: string;
}
export interface SessionRewindCheckParams {
  message_id: string;
  session_id: string;
}
export interface SessionRewindCheckResult {
  conversation: RewindAvailability;
  files: RewindAvailability;
  target: RewindAvailability;
}
export interface RewindAvailability {
  available: boolean;
  reason?: string | null;
}
export interface SessionRewindParams {
  message_id: string;
  scope: RewindScope;
  session_id: string;
}
export interface SessionSearchParams {
  /**
   * 最多返回几条命中，默认 20，上限 200。
   */
  limit?: number | null;
  /**
   * 只搜这个项目里的会话。
   */
  project?: string | null;
  /**
   * 空白分隔的若干个词，每个词按前缀匹配、都要出现在同一段文字里；不能为空（`invalid`）。
   */
  query: string;
}
export interface SessionSearchResult {
  hits: SearchHit[];
}
export interface SearchHit {
  /**
   * 命中的那段文字开始处的事件 seq：用户消息就是 `user_message` 的 seq；assistant 文字是那一段第一个 `text_delta` 的 seq
   * （长文字每 32 KiB 切一段索引，所以同一条回复可以有几个不同的 seq）。
   */
  seq: number;
  session_id: string;
  /**
   * 命中处的片段。除了包住命中词的字面 `<mark>` / `</mark>`，里面没有 HTML：会话文字里原有的
   * `<` `>` `&` 已转义成 `&lt;` `&gt;` `&amp;`，客户端按 `<mark>` 切开后把这三个实体还原成字符、
   * 当纯文本显示即可，不要当 HTML 解析。
   */
  snippet: string;
  /**
   * 会话当前的标题。
   */
  title: string;
  ts_ms: number;
}
export interface SessionSendParams {
  /**
   * `blob.put_end` 的结果，每条至多 20 个。agent 原生收的 mime（`capabilities.attachments`）交给 adapter，
   * 其余落到会话工作目录、路径写在交给 agent 的文字里（ADR-44）。
   */
  attachments?: AttachmentRef[];
  /**
   * 带了附件时可以为空串。
   */
  content: string;
  /**
   * 客户端生成（uuid），重发不重复。
   */
  message_id: string;
  session_id: string;
}
export interface SessionSendResult {
  /**
   * 幂等命中：这条 message_id 之前已收到。
   */
  duplicate?: boolean;
  queued: boolean;
  /**
   * 立即开始的 turn id；进入队列（turn 进行中且 agent 不支持插话）时为空。
   */
  turn_id?: number | null;
}
/**
 * `session.set_marks`：局部更新会话上的用户标注，只改传了的字段。归档不在这里（它有自己的行为约束，见 `session.archive`）。
 */
export interface SessionSetMarksParams {
  follow_up?: boolean | null;
  session_id: string;
}
export interface SessionSetSettingsParams {
  /**
   * 要清除（恢复为未设置）的字段，在 `settings` 合并之后生效；两边都出现时以 `clear` 为准。
   */
  clear?: ClearableSetting[];
  session_id: string;
  /**
   * 增量：只带要改的字段；缺省 / `null` 表示保持（`options` 里值为 `null` 表示删键）。
   */
  settings: SessionSettings;
}
export interface SessionSetSettingsResult {
  /**
   * 实际生效的完整设置（thinking 可能已按新模型回落）。
   */
  settings: SessionSettings;
}
/**
 * `session.sync_base`：把 base 的最新提交合并进 worktree 的分支（base 是远端跟踪分支时先 fetch）。
 */
export interface SessionSyncBaseParams {
  /**
   * 放弃一次有冲突的合并（`git merge --abort`）。
   */
  abort?: boolean;
  session_id: string;
}
export interface SessionSyncBaseResult {
  /**
   * 合进来的 base 提交数。
   */
  commits: number;
  /**
   * 冲突的文件（最多 200 个）。
   */
  conflicts?: string[];
  outcome: SyncOutcome;
}
/**
 * `session.task_output` 的结果：后台命令输出的结尾一段。
 */
export interface SessionTaskOutputResult {
  /**
   * 命令打印的原文，可能带终端控制序列。还没有输出时是空串。
   */
  output: string;
  /**
   * 全部输出的字节数。
   */
  total_bytes: number;
  /**
   * `output` 只是结尾一段，前面的没有带上。
   */
  truncated?: boolean;
}
/**
 * `session.task_stop` / `session.task_output` 的参数：会话里的一个后台任务。
 */
export interface SessionTaskParams {
  session_id: string;
  /**
   * `task` 事件的 `id`。
   */
  task_id: string;
}
export interface SessionWatchParams {
  rewind_events?: boolean;
  session_id: string;
}
export interface TodoAddParams {
  /**
   * 调用方自报「这是 agent 加的」。只会让这一项更不被信任，所以不需要校验。
   */
  agent?: boolean | null;
  body?: string | null;
  due_ms?: number | null;
  handler?: TodoHandler | null;
  /**
   * UUID。已经存在时原样返回已有的那一项（幂等）。
   */
  id: string;
  /**
   * 这一项从哪个会话里来；daemon 只在这一项记成 `kind = agent`、且这个会话存在时才记。
   */
  origin_session?: string | null;
  project?: string | null;
  /**
   * 周期规则（只由人设置：自报 `mcp` 的连接或 `agent: true` → `forbidden`）。
   */
  repeat?: TodoRepeat | null;
  title: string;
}
/**
 * `todo.changed` 通知：新建、修改、删除后发给所有在线客户端（包括发起的那一台）。
 */
export interface TodoChanged {
  deleted?: boolean;
  id: string;
  /**
   * `deleted = true` 时没有。
   */
  todo?: Todo | null;
}
/**
 * `todo.list` 的翻页游标：上一页最后一项的这两个值。
 */
export interface TodoCursor {
  id: string;
  updated_ms: number;
}
/**
 * `todo.delete`：`if_updated_ms` 给了、而这一项现在的 `updated_ms` 不是它，就拒绝（`invalid`，`data.reason = "changed"`，
 * `data.updated_ms` 是现在的值），什么都不删。`if_active_run` 见 [`TodoRunCondition`]；两个条件都给时先看 `if_updated_ms`。
 */
export interface TodoDeleteParams {
  id: string;
  if_active_run?: TodoRunCondition | null;
  if_updated_ms?: number | null;
}
/**
 * 关闭 / 删除一项会先取消它没结束的流程运行；这个条件说调用方同意取消哪一次。整个条件缺省：不看，有就取消。
 * 给了但没有 `run_id`（`{}`）：这一项不能有没结束的运行。给了 `run_id`：没结束的运行只能是它（没有没结束的运行也照常进行）。
 * 不满足：`invalid`（`data.field = "if_active_run"`，`data.reason = "run_active"`，`data.run_id` 是没结束的那次），什么都不改。
 * 节点支持时 `node.info.capabilities.todo_run_guard = true`；旧节点会忽略这个字段。
 */
export interface TodoRunCondition {
  run_id?: string | null;
}
/**
 * `todo.dispatch`：从一项开一个会话，把会话和这一项关联。
 */
export interface TodoDispatchParams {
  /**
   * 同 `session.create`。
   */
  agent: string;
  id: string;
  /**
   * 幂等：和 `session.create` 的 `message_id` 一样。同一个值重试（比如回执丢了）返回第一次的结果，不再开第二个会话、
   * 不多记关联和「经过」；它同时是会话第一条消息的 id。缺省由 daemon 生成（那样就没有幂等）。
   */
  message_id?: string | null;
  /**
   * 「不 push、不开 PR」（agent 的 `no_push` 选项）。缺省 `true`；所选 agent 没有声明这个选项而它为 `true` → `unsupported`。
   */
  no_push?: boolean | null;
  /**
   * Twin 的说明（≤ 2048 字节），接在第一条消息后面，不改这一项的正文（docs/spec/daemon.md § 26.4、§ 27.4）。
   * 只有 Twin 设备（另一个节点的 Twin）能带；别的调用方带了 → `invalid`（`data.field = "note"`，`data.reason = "not_allowed"`）。
   */
  note?: string | null;
  /**
   * 这次派发是哪个会话里的 agent 替用户发起的（docs/spec/daemon.md § 22.9）。自报的：带了它，daemon 多做一层检查
   * （那个会话当前这一轮是不是人发消息开的），不通过 → `forbidden`（`data.field = "origin_session"`）。
   * anycon 拉起的 agent 里运行的 `anycon todo run` 总是带（读 `ANYCON_SESSION_ID`）。
   */
  origin_session?: string | null;
  /**
   * 缺省用这一项的 `project`；两者都没有 → `invalid`（`data.field = "project"`）。给了而且和这一项的不同，派发成功时写回这一项。
   */
  project?: string | null;
  /**
   * 同 `session.create`。
   */
  settings?: SessionSettings;
  /**
   * 同 `session.create`。缺省：项目能开 worktree 就用新的 worktree，否则在项目目录里（不看 `worktree.default`）。
   */
  workspace?: SessionWorkspace | null;
}
/**
 * `todo.dispatch_preview`：这一项现在派发的话，第一条消息会是什么。不改这一项、不开会话；唯一的副作用是先把排着的结果记进「经过」（§ 22.2）。
 */
export interface TodoDispatchPreviewParams {
  id: string;
  /**
   * 同 `todo.dispatch` 的 `no_push`，缺省 `true`（决定第一条消息里有没有「不 push、不开 PR」那一行）。
   */
  no_push?: boolean | null;
  /**
   * 同 `todo.dispatch` 的 `project`：只影响 `rules_text`（派发会选另一个项目时，那个项目的规则）；缺省用这一项自己的项目。
   */
  project?: string | null;
}
export interface TodoDispatchPreviewResult {
  /**
   * 此刻派发会发出的第一条消息，一字不差（同一个组装函数、同一套「之前的结果」的选法）。
   */
  first_message: string;
  /**
   * 此刻开一个这一项的项目的会话会注入的规则文字（docs/spec/daemon.md § 23.5，和 `rule.preview` 同一个函数）；这一项没有项目时
   * 只有全节点规则；没有生效的规则时为空串。不看所选的 agent：它收不收得到由 `AgentInfo.capabilities.system_prompt` 说了算。
   */
  rules_text?: string;
  /**
   * 同一条消息按来源分段（`first_message` = 各段用 `"\n\n"` 连起来）。旧 daemon 没有，读作空。
   */
  segments?: PromptSegment[];
}
export interface TodoDispatchResult {
  session: SessionSummary;
  todo: Todo;
}
/**
 * `todo.event` 通知：这一项的「经过」多了一条，发给所有在线客户端。
 */
export interface TodoEventNotice {
  event: TodoEvent;
  todo_id: string;
}
/**
 * `todo.history` 的参数。
 */
export interface TodoHistoryParams {
  /**
   * 只给 `seq` 小于它的事件（翻页用：上一页最后一条的 `seq`）。
   */
  before_seq?: number | null;
  id: string;
  /**
   * 缺省 50，上限 200。
   */
  limit?: number | null;
}
export interface TodoHistoryResult {
  /**
   * 按 `seq` 从新到旧。
   */
  events: TodoEvent[];
  has_more: boolean;
}
export interface TodoIdParams {
  id: string;
}
export interface TodoListParams {
  /**
   * 返回排在这个游标后面的项（按 `(updated_ms, id)` 从新到旧）。
   */
  before?: TodoCursor | null;
  /**
   * 缺省只给没关闭的；`true` 时也给 `done` / `dropped`。
   */
  include_closed?: boolean | null;
  /**
   * 缺省 200，上限 1000。
   */
  limit?: number | null;
  project?: string | null;
}
export interface TodoListResult {
  /**
   * 后面还有没给出的项（一页另有 1 MiB 的字节预算，可能少于 `limit`）。
   */
  has_more: boolean;
  todos: Todo[];
}
/**
 * `todo.repeat_preview`：一个周期项（模板）复制出来的下一项交给 Twin 时会发出的第一条消息，分段标明来源。
 * 给了的字段代替存着的值（表单里还没保存的内容）。`id` 还不在库里时，给了 `title` 就按一个还没保存的模板处理
 * （条数为 0，用法说明里用这个 id：清单项的 id 由客户端生成）。
 */
export interface TodoRepeatPreviewParams {
  /**
   * 表单里的正文；校验同 `todo.add`。
   */
  body?: string | null;
  id: string;
  keep_state?: boolean | null;
  /**
   * 缺省 `true`（Twin 派发总是带「不 push、不开 PR」；人手动派发也缺省带）。
   */
  no_push?: boolean | null;
  /**
   * 表单里的项目，只影响 `rules_text`；空白表示没有项目。
   */
  project?: string | null;
  state_hint_off?: boolean | null;
  /**
   * 表单里的标题；校验同 `todo.add`。
   */
  title?: string | null;
}
export interface TodoRepeatPreviewResult {
  /**
   * 和真正派发同一个组装函数得到的全文；新复制出来的项还没有之前的报告，所以没有那一段。
   */
  first_message: string;
  /**
   * 此刻开一个模板所在项目的会话会注入的规则文字（同 `todo.dispatch_preview`）。
   */
  rules_text?: string;
  segments: PromptSegment[];
  /**
   * 这个模板现在存着的条数（开关关着时也照实给）。
   */
  state_count: number;
  /**
   * 状态用法说明的「抄进正文」版本：命令里用模板的 id（对之后每一次复制都有效），不带条数那一行。
   */
  state_usage_text: string;
}
export interface TodoUpdateParams {
  /**
   * 调用方自报是 agent；不能把处理人设成 Twin，也不算人收下了这一项。
   */
  agent?: boolean | null;
  body?: string | null;
  /**
   * 要清空的可选字段，在合并之后生效。
   */
  clear?: ClearableTodoField[];
  due_ms?: number | null;
  handler?: TodoHandler | null;
  id: string;
  /**
   * 这次改动把一项从没关闭改成关闭时，对它没结束的流程运行的条件（见 [`TodoRunCondition`]）；别的改动忽略它。
   */
  if_active_run?: TodoRunCondition | null;
  project?: string | null;
  /**
   * 设置或替换周期规则（规则变了就从现在起重新算下一次）；清掉用 `clear: ["repeat"]`。同 `todo.add`，只由人设置。
   */
  repeat?: TodoRepeat | null;
  /**
   * `true`：把 `unreviewed` 清掉（`false` 或对已经收下的项会被忽略）。
   */
  reviewed?: boolean | null;
  state?: TodoState | null;
  title?: string | null;
}
export interface TrashEntry {
  bytes: number;
  /**
   * `.trash/` 下的目录名，如 `my-app-20261011T120000Z`。每个根有自己的 `.trash/`，id 在所有根之间唯一。
   */
  id: string;
  original_name: string;
  /**
   * 条目所在（也是 `restore` 还原到）的 workspace 根。老版本的 daemon 不给，客户端当作主根。
   */
  root?: string | null;
  trashed_at_ms: number;
}
export interface TwinAnswerParams {
  answer: string;
  id: string;
}
export interface TwinChanged {
  run?: TwinRun | null;
  state: TwinState;
}
export interface TwinRun {
  decisions: TwinDecision[];
  dry_run: boolean;
  error?: JudgeError | null;
  finished_ms?: number | null;
  id: string;
  items: string[];
  judge_calls: string[];
  /**
   * 本机为 local；Twin 连接以设备 id 作请求方。
   */
  requester: string;
  result: TwinRunResult;
  started_ms: number;
  triggers: TwinTrigger[];
  /**
   * 这次运行所有判断调用的用量之和；调用都没报告的成员缺省。
   */
  usage?: JudgeUsage | null;
}
export interface TwinDecision {
  action: TwinAction;
  /**
   * 派发到哪个节点（节点表里的 id）；缺省 = 本机。只用于显示。
   */
  node?: string | null;
  /**
   * 解析后的动作参数；试跑据此展示计划，不保存原始模型输出。
   */
  note?: string | null;
  options?: string[];
  outcome: TwinDecisionOutcome;
  project?: string | null;
  question?: string | null;
  question_id?: string | null;
  reason: string;
  rules: string[];
  session_id?: string | null;
  /**
   * `invalid` 时由 daemon 生成的检查代码（docs/spec/daemon.md § 26.4）。
   */
  skip_detail?: string | null;
  skip_reason?: TwinSkipReason | null;
  todo_id: string;
}
/**
 * 一个本地日的 Twin 统计。数据来自节点保留的运行记录（90 天）和待办的经过（已删除待办的经过没了），所以旧日子的数字可能变小。
 */
export interface TwinDayStats {
  /**
   * 这天由未关闭（非 `done` / `dropped`）变为 `done` 的 `state` 事件数，且本机 Twin 在事件时间或之前派发过这一项。
   * 已关闭项在 `done` 和 `dropped` 之间改来改去不算；重新打开后再关闭算新的一次。
   */
  accepted?: number;
  /**
   * 节点本地时间的 `YYYY-MM-DD`。
   */
  date: string;
  decisions?: TwinDecisionCounts;
  /**
   * 同 `accepted`，但是变为 `dropped`。
   */
  dropped?: number;
  dry_runs?: number;
  /**
   * 这天待办经过里的 `handed_back` 事件数：Twin 没做完就交回给人的次数（`hand_back` 判断、连续 3 次失败、2 小时卡住）。
   * 不含 `done` 判断（Twin 认为做完了，请人确认）写的那一条。
   */
  handed_back?: number;
  /**
   * 这天开始的所有运行（含试跑，它们也占预算）发起的判断调用次数。
   */
  judge_calls?: number;
  /**
   * 这天开始的非试跑运行，按 `result`。
   */
  runs?: TwinRunCounts;
  /**
   * 非试跑运行里 `outcome = skipped` 的决定数。
   */
  skipped?: number;
  /**
   * 这一天开始的本地零点。
   */
  start_ms: number;
  /**
   * 这天的 `taken_over` 事件数，只算本机 Twin 派发过（不晚于事件）的项；Twin 设备派来的会话里的接手不算。
   */
  taken_over?: number;
  /**
   * 这天每个 `accepted` 事件的（事件时间 - 该项在事件时间或之前最近一次被本机 Twin 派发的时间）之和；平均 = `turnaround_ms / accepted`。
   */
  turnaround_ms?: number;
  /**
   * 这些调用的用量之和。
   */
  usage?: JudgeUsage | null;
}
/**
 * 非试跑运行里 `outcome = executed` 的决定按动作的计数。
 */
export interface TwinDecisionCounts {
  ask_advisor?: number;
  ask_user?: number;
  dispatch?: number;
  done?: number;
  hand_back?: number;
  wait?: number;
}
/**
 * 非试跑运行按 `result` 的计数。
 */
export interface TwinRunCounts {
  budget?: number;
  cancelled?: number;
  done?: number;
  failed?: number;
  idle?: number;
}
/**
 * `twin.delete_runs` 的参数：删除本机 Twin 在 `[from_ms, to_ms)` 里开始的运行记录。日界线由客户端按自己的时区算好再传。
 */
export interface TwinDeleteRunsParams {
  from_ms: number;
  /**
   * 不含；必须大于 `from_ms`，否则 `invalid`，`data.field = "to_ms"`。
   */
  to_ms: number;
}
/**
 * `twin.delete_runs` 的结果。
 */
export interface TwinDeleteRunsResult {
  /**
   * 删掉了几条。还没结束的运行不删，也不计入。
   */
  deleted: number;
}
export interface TwinDryRunResult {
  run: TwinRun;
}
/**
 * `twin.get` 的参数。
 */
export interface TwinGetParams {
  /**
   * 读谁的范围：缺省 `local`（本机 Twin）；也可以是一个已配对的 Twin 设备（`DeviceKind::Twin`）的设备 id，读 B 给这条 Twin 连接
   * 的设置（docs/spec/daemon.md § 27.3）。不是已存在的 Twin 设备 → `not_found`。
   */
  requester?: string | null;
}
export interface TwinGetResult {
  configured: boolean;
  /**
   * 仍在范围内、但上一次判断放不进输入（§ 26.4 的大小上限）的待办 id。只在内存里，重启后为空。
   */
  deferred?: string[];
  enabled: boolean;
  /**
   * 最近一次真实唤醒（不含试跑），按 `started_ms`；可能还在运行（没有 `finished_ms`）。
   */
  last_run?: TwinRunBrief | null;
  /**
   * 已配置、本机启用且未暂停时：待处理触发的合并截止时间（运行中没有）和下一次兜底 tick 里较早的那个；都没有则缺省。
   * 读取时的快照，变化时不发通知。
   */
  next_wake_ms?: number | null;
  /**
   * 在 Twin 范围内（§ 26.1），但既不在 `working` 里也没有未回答的问题的待办 id。
   */
  queued?: string[];
  scope: TwinScope;
  state: TwinState;
  today: TwinToday;
  waiting: string[];
  working: string[];
}
/**
 * 一次运行的摘要（`TwinGetResult.last_run`）：不含每项的决定，要看细节用 `twin.runs`。
 */
export interface TwinRunBrief {
  error?: JudgeError | null;
  /**
   * 缺省 = 还在运行。
   */
  finished_ms?: number | null;
  id: string;
  result: TwinRunResult;
  started_ms: number;
  triggers: TwinTrigger[];
}
export interface TwinScope {
  agent?: string | null;
  daily_dispatches: number;
  max_sessions: number;
  mode?: string | null;
  model?: string | null;
  paused: boolean;
  projects: string[];
}
export interface TwinToday {
  dispatches: number;
  judge_calls: number;
}
/**
 * 一条 Twin 连接（A 记下的，表 `twin_links`）。
 */
export interface TwinLink {
  /**
   * B 的静态公钥指纹。
   */
  fingerprint: string;
  group?: string | null;
  name: string;
  /**
   * B 的节点 id。
   */
  node_id: string;
  /**
   * 这条连接现在在线。
   */
  online?: boolean;
  paired_ms: number;
  /**
   * 上一次的 `twin.peer_status`；还没取到过为空。
   */
  status?: TwinPeerStatus | null;
}
/**
 * B 对这条 Twin 连接开放了什么、还剩多少（`twin.peer_status` 的结果，只给这条连接自己的）。
 */
export interface TwinPeerStatus {
  /**
   * B 现在接受 Twin 连接（`[twin] accept_links`）。
   */
  accept_links: boolean;
  agents: TwinPeerAgent[];
  /**
   * B 的分组名。
   */
  group?: string | null;
  /**
   * B 的节点名。
   */
  name: string;
  /**
   * 这条连接被 B 暂停了。
   */
  paused: boolean;
  /**
   * 对这条连接开放的项目；空 = 什么都没开放。
   */
  projects: string[];
  /**
   * 这个本地日还能派发几次。
   */
  remaining_dispatches: number;
  /**
   * 这条连接还能同时派出几个会话：它的上限和给人留的名额里更紧的那个，减去已在处理中的。
   */
  remaining_sessions: number;
}
export interface TwinPeerAgent {
  id: string;
  label: string;
  /**
   * agent 现在可用（已安装、已登录）。
   */
  ready: boolean;
}
/**
 * `twin.link` 的参数：A 的 daemon 用 B 发的短码以 Twin 设备的身份和 B 配对。
 */
export interface TwinLinkParams {
  /**
   * B 的 `node.twin_link_code` 发出的短码。
   */
  code: string;
  /**
   * B 的节点 id：配对完成后核对，对不上就失败并丢掉这次配对。
   */
  node_id: string;
}
export interface TwinLinksResult {
  links: TwinLink[];
}
export interface TwinQuestion {
  answer?: string | null;
  answered_by?: TodoActor | null;
  answered_ms?: number | null;
  created_ms: number;
  id: string;
  options?: string[];
  question: string;
  status: TwinQuestionStatus;
  todo_id: string;
}
export interface TwinQuestionNotice {
  question: TwinQuestion;
}
export interface TwinQuestionsParams {
  open_only?: boolean | null;
}
export interface TwinQuestionsResult {
  questions: TwinQuestion[];
}
export interface TwinRunsParams {
  before_ms?: number | null;
  limit?: number | null;
}
export interface TwinRunsResult {
  runs: TwinRun[];
}
export interface TwinSetParams {
  agent?: string | null;
  /**
   * 合并字段之后清空；恢复 agent / model / mode 的缺省选择。
   */
  clear?: ClearableTwinField[];
  daily_dispatches?: number | null;
  max_sessions?: number | null;
  mode?: string | null;
  model?: string | null;
  paused?: boolean | null;
  projects?: string[] | null;
  /**
   * 改谁的范围，同 [`TwinGetParams::requester`]。
   */
  requester?: string | null;
}
/**
 * `twin.stats` 的参数。只统计本机 Twin。
 */
export interface TwinStatsParams {
  /**
   * 统计最近几个本地日（含今天），1..=90，缺省 7；越界 → `invalid`，`data.field = "days"`。
   */
  days?: number | null;
}
/**
 * `twin.stats` 的结果。
 */
export interface TwinStatsResult {
  /**
   * 节点本地时区的每一天，按日期升序，最后一项是今天；没有活动的日子也在，数字为 0。
   */
  days: TwinDayStats[];
}
/**
 * `twin.unlink` 的参数：A 忘掉这一条连接（关掉传输、删记录）。B 上的设备记录要在 B 上吊销。
 */
export interface TwinUnlinkParams {
  node_id: string;
}
/**
 * `workspace.branches`：给新建会话的「基于哪个分支」下拉框列分支。
 */
export interface WorkspaceBranchesParams {
  project: string;
}
export interface WorkspaceBranchesResult {
  /**
   * 项目目录当前检出的分支；HEAD 是 detached 时为空。
   */
  current?: string | null;
  /**
   * 新会话默认的 base：当前分支有上游（`origin/main`）时是上游，否则是当前分支；detached 时是 HEAD 的提交。
   */
  default_base: string;
  /**
   * 本地分支，按最近提交时间倒序，最多 200 个。不含 anycon 自己建的 worktree 分支（`<branch_prefix>/…`）。
   */
  local: string[];
  /**
   * 远端跟踪分支（`origin/main`），同样排序和上限，不含 `* /HEAD`。
   */
  remote: string[];
  /**
   * 任何一组被截断时为 true。
   */
  truncated?: boolean;
}
/**
 * `workspace.browse`：给「关联已有目录」的选择器列本机目录。只列目录，只在 `workspace.link_roots` 之内。
 */
export interface WorkspaceBrowseParams {
  /**
   * 要列的目录（绝对路径或 `~/…`）。缺省 = `roots` 的第一项。
   */
  path?: string | null;
  /**
   * 也列出以 `.` 开头的目录。默认 false。
   */
  show_hidden?: boolean;
}
export interface WorkspaceBrowseResult {
  /**
   * `path` 本身不能关联、又不是因为已经是项目时，给出原因（规则同 `BrowseEntry.blocked`）。
   */
  blocked?: LinkBlock | null;
  /**
   * 子目录，按名字排序。跟随符号链接；解析后落在 `roots` 之外的不列。
   */
  entries: BrowseEntry[];
  /**
   * `path` 本身能不能直接关联（规则同 `BrowseEntry.linkable`）。
   */
  linkable: boolean;
  /**
   * 上一级的绝对路径；`path` 已经是某个 root 时为空（不能再往上）。
   */
  parent?: string | null;
  /**
   * canonicalize 之后的绝对路径。
   */
  path: string;
  /**
   * `path` 本身已经是项目时给出项目名。
   */
  project?: string | null;
  /**
   * 可浏览、可关联的范围：`workspace.link_roots` 展开并 canonicalize 后的绝对路径。
   */
  roots: string[];
  /**
   * 子目录超过 1000 个时只给前 1000 个。
   */
  truncated?: boolean;
}
/**
 * `workspace.changed` 通知。
 */
export interface WorkspaceChanged {
  added?: string[];
  removed?: string[];
  renamed?: RenamedProject[];
  /**
   * 这些项目推导出来的元数据（`git`）有了或变了——比如 daemon 重启后冷缓存里第一次算完（ADR-34）。
   * 客户端重新 `workspace.list`。
   */
  updated?: string[];
}
export interface RenamedProject {
  from: string;
  to: string;
}
export interface WorkspaceCloneParams {
  name?: string | null;
  /**
   * 克隆到哪个 workspace 根下，规则同 `WorkspaceCreateParams.root`。
   */
  root?: string | null;
  /**
   * 只允许 `https://`、`ssh://`、`git@host:path` 三种形式。
   */
  url: string;
}
export interface WorkspaceCreateParams {
  git_init?: boolean;
  name: string;
  /**
   * 在哪个 workspace 根下新建。必须是 `node.info.workspace_roots` 里的某一项的 `path`；缺省 = 主根；
   * 不在列表里 → `invalid`，在列表里但现在不可用（`available = false`）→ `not_found`。
   */
  root?: string | null;
}
/**
 * `workspace.link`：把本机一个已有目录关联为项目。
 */
export interface WorkspaceLinkParams {
  /**
   * 项目名；缺省取目录名。规则同 `workspace.create`，不能和已有项目（根目录下的或关联的）重名。
   */
  name?: string | null;
  /**
   * 本机绝对路径；`~` / `~/…` 按 daemon 用户的 HOME 展开。必须是已存在的目录，
   * canonicalize 之后要在 `workspace.link_roots` 之内。
   */
  path: string;
}
export interface WorkspaceListResult {
  projects: Project[];
  /**
   * 主根（`node.info.workspace_roots` 里 `primary` 的那一项）。其余根下的项目看 `Project.root`。
   */
  root: string;
}
export interface WorkspaceNameParams {
  name: string;
}
/**
 * `workspace.remove_worktree`：删掉一个已保留或没有会话的 worktree。会话还没归档时返回 `busy`。
 */
export interface WorkspaceRemoveWorktreeParams {
  /**
   * 同时删掉分支（`git branch -D`）。分支上有没合并的提交也会丢。
   */
  delete_branch?: boolean;
  /**
   * 有未提交的改动也删（丢弃这些改动）。为 false 而有改动时返回 `invalid`，`data.reason = "uncommitted_changes"`。
   */
  force?: boolean;
  id: string;
}
export interface WorkspaceRenameParams {
  from: string;
  to: string;
}
export interface WorkspaceTrashIdParams {
  id: string;
}
export interface WorkspaceTrashListResult {
  entries: TrashEntry[];
}
/**
 * `workspace.worktrees`。
 */
export interface WorkspaceWorktreesParams {
  /**
   * 只列这个项目的；缺省 = 全部项目。
   */
  project?: string | null;
}
export interface WorkspaceWorktreesResult {
  worktrees: WorktreeInfo[];
}
/**
 * 一个由 anycon 建的 worktree。
 */
export interface WorktreeInfo {
  /**
   * 分支上 base 之后自己的提交数。
   */
  ahead: number;
  /**
   * base 的展示名，规则同 `SessionWorktree.base`（短引用名，或提交的前 12 位）。
   */
  base: string;
  branch: string;
  /**
   * 磁盘占用；统计超过时间预算时为空。
   */
  bytes?: number | null;
  created_at_ms: number;
  /**
   * 所属流程车道的编号；运行自己的和普通 worktree 没有。
   */
  flow_lane?: number | null;
  /**
   * daemon 生成的 id（`wt_` + 22 位 base62）。
   */
  id: string;
  /**
   * 相对项目目录的路径，如 `.anycon/worktrees/fix-login`。
   */
  path: string;
  project: string;
  /**
   * 这个 worktree 属于哪次流程运行（含车道的 worktree）；普通 worktree 为空。
   */
  run_id?: string | null;
  /**
   * 所属会话；会话删掉之后为空（「没有会话的 worktree」）。
   */
  session_id?: string | null;
  session_title?: string | null;
  state: WorktreeState;
  /**
   * 未提交的文件数（含未跟踪的）；目录不在时为 0。
   */
  uncommitted: number;
}
