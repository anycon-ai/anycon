//! 流程收尾读会话的 turn 和事件（docs/spec/daemon.md § 28.8「收尾」「取输出」）：一个会话最近的几轮、一轮里最后一个文字块的末尾、
//! 一轮里最后一个 `error` 事件。只读；读出来的文字是会话内容：不进日志、不进审计。

use anycon_protocol::TurnDoneReason;

use super::{Result, Store};

/// 会话的一轮（`turns` 表的一行），加上开这一轮的那条用户消息是谁发的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub turn_id: u64,
    /// 开这一轮的第一条用户消息；空串 = agent 自己开的这一轮（docs/spec/daemon.md § 7.5，后台任务结束之后 CLI 自己跑的一轮）。
    pub message_id: String,
    /// 那条用户消息的 `by_device`（`events` 里 `kind = 'user_message'`、`ref_id = message_id` 那一行的事件 JSON）：
    /// 运行替它发的消息（第一条、补要、续做）是运行的 id（`Caller::flow`）。agent 自己开的、消息找不到时为 `None`。
    pub opened_by: Option<String>,
    pub started_ms: u64,
    /// 还没结束为 `None`。
    pub ended_ms: Option<u64>,
    /// `turns.reason` 解析出来的结束原因；还没结束、或者库里是这个版本不认识的字符串时为 `None`。
    /// daemon 重启时还开着的 turn 被记成 `error`（`turns_close_open`），没有对应的 `error` 事件。
    pub reason: Option<TurnDoneReason>,
}

/// 一轮里最后一个 `error` 事件（`Event::Error`）的错误码和限额恢复时间。`message` 不读：它是 agent 写的内容，调度用不到。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnError {
    pub code: String,
    /// 限额类错误带的恢复时间（`Event::Error.resets_at_ms`）。
    pub resets_at_ms: Option<u64>,
}

impl Store {
    /// 会话最近的 `limit` 轮，按 `turn_id` 从新到旧（含还没结束的那一轮）。`opened_by` 在同一次查询里取（`LEFT JOIN events`，
    /// `json_extract(event, '$.by_device')`），不逐轮再查。会话不存在时为空。
    pub async fn session_turns_desc(&self, session_id: &str, limit: u32) -> Result<Vec<TurnRow>> {
        let _ = (session_id, limit);
        todo!("writer B")
    }

    /// 一轮里最后一个文字块的末尾 `max_bytes` 字节（在码点边界上截，保留末尾）。没有文字是空串。
    ///
    /// 「文字块」和 `todo_dispatch::LastText` 的规则相同：`text_delta` 往当前块里追加（空串的 delta 不算），`text_done` 结束当前块，
    /// 之后的第一个非空 delta 开始新的一块；取最后一块（最后一个 `text_done` 之后还有 delta 时，就是那些 delta）。
    ///
    /// 只看 `session_id` 这个会话里 `turn_id` 等于这一轮、`kind IN ('text_delta', 'text_done')` 的事件。从最新的往回读（`ORDER BY seq DESC`，
    /// 用流式读取），凑够 `max_bytes` 或者碰到这一块的开头就停：内存里最多放 `max_bytes` 加一个 delta，读的事件数和这一块的长度成正比，
    /// 不和整个会话的长度成正比。
    pub async fn turn_text_tail(&self, session_id: &str, turn_id: u64, max_bytes: usize) -> Result<String> {
        let _ = (session_id, turn_id, max_bytes);
        todo!("writer B")
    }

    /// 一轮里最后一个 `error` 事件（`kind = 'error'`、`turn_id` 等于这一轮，`seq` 最大的那个）；没有为 `None`。
    /// 事件 JSON 解析不出来的当作没有，不报错。
    pub async fn turn_last_error(&self, session_id: &str, turn_id: u64) -> Result<Option<TurnError>> {
        let _ = (session_id, turn_id);
        todo!("writer B")
    }
}
