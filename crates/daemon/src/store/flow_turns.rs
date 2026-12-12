//! 流程收尾读会话的 turn 和事件（docs/spec/daemon.md § 30.8「收尾」「取输出」）：一个会话最近的几轮、一轮里最后一个文字块的末尾、
//! 一轮里最后一个 `error` 事件。只读；读出来的文字是会话内容：不进日志、不进审计。

use anycon_protocol::TurnDoneReason;
use futures::TryStreamExt;
use serde_json::Value;
use sqlx::Row;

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

/// `turns.reason` 里 `end_turn` 写的字符串；不认识的为 `None`。
fn parse_reason(s: &str) -> Option<TurnDoneReason> {
    Some(match s {
        "completed" => TurnDoneReason::Completed,
        "cancelled" => TurnDoneReason::Cancelled,
        "error" => TurnDoneReason::Error,
        "max_turns" => TurnDoneReason::MaxTurns,
        "budget" => TurnDoneReason::Budget,
        _ => return None,
    })
}

/// 不超过 `max` 字节的、落在码点边界上的后缀。
fn tail_at_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

impl Store {
    /// 最近一轮由消息开启的 turn 以及其开启者；agent 自开的轮次不改变进程的归属（docs/spec/daemon.md § 30.10）。
    /// 内层为 `None` 表示找到了 turn 但没有找到消息，不能据此认定进程属于运行。
    pub async fn latest_turn_opener(&self, session_id: &str) -> Result<Option<Option<String>>> {
        let opener = sqlx::query_scalar(
            "SELECT json_extract(e.event, '$.by_device') FROM (SELECT message_id FROM turns \
             WHERE session_id = ?1 AND message_id != '' ORDER BY turn_id DESC LIMIT 1) t \
             LEFT JOIN events e ON e.session_id = ?1 AND e.kind = 'user_message' AND e.ref_id = t.message_id \
             ORDER BY e.seq LIMIT 1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(opener)
    }

    /// 会话最近的 `limit` 轮，按 `turn_id` 从新到旧（含还没结束的那一轮）。`opened_by` 在同一次查询里取（`LEFT JOIN events`，
    /// `json_extract(event, '$.by_device')`），不逐轮再查。会话不存在时为空。
    pub async fn session_turns_desc(&self, session_id: &str, limit: u32) -> Result<Vec<TurnRow>> {
        let rows = sqlx::query(
            "SELECT t.turn_id, t.message_id, t.started_ms, t.ended_ms, t.reason, \
             json_extract(e.event, '$.by_device') \
             FROM turns t LEFT JOIN events e ON e.session_id = t.session_id AND e.kind = 'user_message' \
             AND e.ref_id = t.message_id \
             WHERE t.session_id = ? ORDER BY t.turn_id DESC LIMIT ?",
        )
        .bind(session_id)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| TurnRow {
                turn_id: r.get::<i64, _>(0) as u64,
                message_id: r.get(1),
                started_ms: r.get::<i64, _>(2) as u64,
                ended_ms: r.get::<Option<i64>, _>(3).map(|v| v as u64),
                reason: r.get::<Option<String>, _>(4).and_then(|s| parse_reason(&s)),
                opened_by: r.get::<Option<String>, _>(5),
            })
            .collect())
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
        // `turn_id` 随 `seq` 单调不减：读到属于更早一轮的事件就到头了，不会一路读回会话开头。
        // 碰到的第一行更早的事件只用来收尾；再往前的行不会被读到（也就不会被 `json_extract` 解析）。
        let mut rows = sqlx::query(
            "SELECT kind, turn_id, json_extract(event, '$.text') FROM events \
             WHERE session_id = ?1 AND turn_id <= ?2 AND kind IN ('text_delta', 'text_done') ORDER BY seq DESC",
        )
        .bind(session_id)
        .bind(turn_id as i64)
        .fetch(&self.pool);
        // 从新到旧收集这一块的片段。
        let mut pieces: Vec<String> = Vec::new();
        let mut have = 0usize;
        while let Some(row) = rows.try_next().await? {
            if (row.get::<i64, _>(1) as u64) < turn_id {
                break;
            }
            let kind: String = row.get(0);
            if kind == "text_done" {
                // 还没读到任何非空 delta：这是最后一块的结尾标记，继续往前；读到过：这一块的开头在它后面。
                if pieces.is_empty() {
                    continue;
                }
                break;
            }
            let text: Option<String> = row.get(2);
            let Some(text) = text.filter(|t| !t.is_empty()) else { continue };
            have += text.len();
            pieces.push(text);
            if have >= max_bytes {
                break;
            }
        }
        pieces.reverse();
        let all = pieces.concat();
        Ok(tail_at_boundary(&all, max_bytes).to_string())
    }

    /// 这一轮里、或者这一轮结束之后，有没有 `Event::Notice`，它的 `code` 是 `codes` 里的一个（镜像 agent 的节点不在线时会话记下的提示，
    /// docs/spec/daemon.md § 30.16）。`message` 不读。
    ///
    /// 两种位置都算：`turn_id` 等于这一轮的；以及没挂在任何一轮上、事件序号在这一轮最后一个事件之后的（会话空闲时掉线记下的提示
    /// 没有 `turn_id`）。`turn_id` 为 `None`（没有结束过的一轮）时，会话里任何一条都算。从最新的往回读，读到属于更早一轮的提示就停。
    pub async fn turn_has_notice(&self, session_id: &str, turn_id: Option<u64>, codes: &[&str]) -> Result<bool> {
        let mut rows = sqlx::query(
            "SELECT turn_id, seq, json_extract(event, '$.code') FROM events \
             WHERE session_id = ?1 AND kind = 'notice' ORDER BY seq DESC",
        )
        .bind(session_id)
        .fetch(&self.pool);
        // 这一轮最后一个事件的序号，碰到第一条没有 `turn_id` 的候选时才读一次；这一轮没有任何事件时位置未知，不匹配。
        let mut turn_end: Option<Option<i64>> = None;
        while let Some(row) = rows.try_next().await? {
            let row_turn: Option<i64> = row.get(0);
            if let (Some(t), Some(row_turn)) = (turn_id, row_turn) {
                if (row_turn as u64) < t {
                    break;
                }
            }
            if !row.get::<Option<String>, _>(2).is_some_and(|code| codes.contains(&code.as_str())) {
                continue;
            }
            let Some(t) = turn_id else { return Ok(true) };
            match row_turn {
                Some(row_turn) if row_turn as u64 == t => return Ok(true),
                // 比这一轮更晚的轮次里的提示：不是这一轮的，也不是它之后空闲时记下的
                Some(_) => {}
                None => {
                    let end = match turn_end {
                        Some(e) => e,
                        None => {
                            let e: Option<i64> = sqlx::query_scalar(
                                "SELECT MAX(seq) FROM events WHERE session_id = ?1 AND turn_id = ?2",
                            )
                            .bind(session_id)
                            .bind(t as i64)
                            .fetch_one(&self.pool)
                            .await?;
                            *turn_end.insert(e)
                        }
                    };
                    if end.is_some_and(|end| row.get::<i64, _>(1) > end) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// 一轮里最后一个 `error` 事件（`kind = 'error'`、`turn_id` 等于这一轮，`seq` 最大的那个）；没有为 `None`。
    /// 事件 JSON 解析不出来的当作没有，不报错。读到属于更早一轮的事件就停（同 [`Store::turn_text_tail`]）。
    pub async fn turn_last_error(&self, session_id: &str, turn_id: u64) -> Result<Option<TurnError>> {
        let mut rows = sqlx::query(
            "SELECT turn_id, event FROM events \
             WHERE session_id = ?1 AND turn_id <= ?2 AND kind = 'error' ORDER BY seq DESC",
        )
        .bind(session_id)
        .bind(turn_id as i64)
        .fetch(&self.pool);
        let Some(row) = rows.try_next().await? else { return Ok(None) };
        if (row.get::<i64, _>(0) as u64) < turn_id {
            return Ok(None);
        }
        let text: String = row.get(1);
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Ok(None) };
        let Some(code) = v.get("code").and_then(Value::as_str) else { return Ok(None) };
        Ok(Some(TurnError { code: code.to_string(), resets_at_ms: v.get("resets_at_ms").and_then(Value::as_u64) }))
    }
}

#[cfg(test)]
mod tests {
    use anycon_protocol::{Event, SessionEvent};

    use super::*;

    async fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("daemon.db")).await.unwrap();
        (d, s)
    }

    async fn add(s: &Store, sid: &str, seq: u64, turn: Option<u64>, event: Event) {
        let ev = SessionEvent { session_id: sid.into(), seq, ts_ms: 1000 + seq, turn_id: turn, event };
        s.append_event(&ev).await.unwrap();
    }

    fn delta(t: &str) -> Event {
        Event::TextDelta { text: t.into() }
    }

    fn user(id: &str, by: &str) -> Event {
        Event::UserMessage { message_id: id.into(), content: "x".into(), by_device: by.into(), attachments: vec![] }
    }

    fn error(code: &str, resets: Option<u64>) -> Event {
        Event::Error {
            code: code.into(),
            message: "m".into(),
            recoverable: true,
            resets_at_ms: resets,
            limit_scope: None,
        }
    }

    #[tokio::test]
    async fn turns_come_newest_first_with_limit_and_openers() {
        let (_d, s) = store().await;
        add(&s, "s", 1, None, user("m1", "run-1")).await;
        s.turn_start("s", 1, "m1", 10).await.unwrap();
        s.turn_end("s", 1, 20, "completed", None).await.unwrap();
        add(&s, "s", 2, None, user("m2", "dev-human")).await;
        s.turn_start("s", 2, "m2", 30).await.unwrap();
        s.turn_end("s", 2, 40, "weird", None).await.unwrap();
        // agent 自己开的一轮：空 message_id。
        s.turn_start("s", 3, "", 50).await.unwrap();
        s.turn_end("s", 3, 60, "cancelled", None).await.unwrap();
        // 消息找不到。
        s.turn_start("s", 4, "gone", 70).await.unwrap();
        // 另一个会话不混进来。
        s.turn_start("other", 1, "", 5).await.unwrap();

        let all = s.session_turns_desc("s", 10).await.unwrap();
        let ids: Vec<u64> = all.iter().map(|t| t.turn_id).collect();
        assert_eq!(ids, vec![4, 3, 2, 1]);
        assert_eq!(all[0].ended_ms, None);
        assert_eq!(all[0].reason, None);
        assert_eq!(all[0].opened_by, None);
        assert_eq!(all[1].opened_by, None);
        assert_eq!(all[1].message_id, "");
        assert_eq!(all[1].reason, Some(TurnDoneReason::Cancelled));
        assert_eq!(all[2].opened_by.as_deref(), Some("dev-human"));
        assert_eq!(all[2].ended_ms, Some(40));
        assert_eq!(all[2].reason, None, "unknown reason string");
        assert_eq!(all[3].opened_by.as_deref(), Some("run-1"));
        assert_eq!(all[3].reason, Some(TurnDoneReason::Completed));
        assert_eq!(all[3].started_ms, 10);

        assert_eq!(s.session_turns_desc("s", 2).await.unwrap().len(), 2);
        assert!(s.session_turns_desc("nobody", 5).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn latest_message_opener_skips_any_number_of_agent_turns() {
        let (_d, s) = store().await;
        assert_eq!(s.latest_turn_opener("s").await.unwrap(), None);
        for (i, (id, by)) in [("m1", "run"), ("m2", "human")].into_iter().enumerate() {
            let turn = i as u64 + 1;
            add(&s, "s", turn, Some(turn), user(id, by)).await;
            s.turn_start("s", turn, id, turn).await.unwrap();
        }
        for turn in 3..=25 {
            s.turn_start("s", turn, "", turn).await.unwrap();
        }
        assert_eq!(s.latest_turn_opener("s").await.unwrap(), Some(Some("human".into())));
        s.turn_start("s", 26, "missing", 26).await.unwrap();
        assert_eq!(s.latest_turn_opener("s").await.unwrap(), Some(None));
    }

    #[tokio::test]
    async fn every_reason_string_parses() {
        let (_d, s) = store().await;
        for (i, r) in ["completed", "cancelled", "error", "max_turns", "budget"].iter().enumerate() {
            let t = i as u64 + 1;
            s.turn_start("s", t, "", 1).await.unwrap();
            s.turn_end("s", t, 2, r, None).await.unwrap();
        }
        let got: Vec<_> = s.session_turns_desc("s", 10).await.unwrap().into_iter().rev().map(|t| t.reason).collect();
        assert_eq!(
            got,
            vec![
                Some(TurnDoneReason::Completed),
                Some(TurnDoneReason::Cancelled),
                Some(TurnDoneReason::Error),
                Some(TurnDoneReason::MaxTurns),
                Some(TurnDoneReason::Budget)
            ]
        );
    }

    #[tokio::test]
    async fn text_tail_single_block_and_empty_deltas() {
        let (_d, s) = store().await;
        add(&s, "s", 1, Some(1), delta("hel")).await;
        add(&s, "s", 2, Some(1), delta("")).await;
        add(&s, "s", 3, Some(1), delta("lo")).await;
        add(&s, "s", 4, Some(1), Event::TextDone {}).await;
        assert_eq!(s.turn_text_tail("s", 1, 100).await.unwrap(), "hello");
        assert_eq!(s.turn_text_tail("s", 1, 3).await.unwrap(), "llo");
        assert_eq!(s.turn_text_tail("s", 2, 100).await.unwrap(), "");
        assert_eq!(s.turn_text_tail("other", 1, 100).await.unwrap(), "");
    }

    #[tokio::test]
    async fn text_tail_last_block_wins() {
        let (_d, s) = store().await;
        add(&s, "s", 1, Some(1), delta("first")).await;
        add(&s, "s", 2, Some(1), Event::TextDone {}).await;
        add(&s, "s", 3, Some(1), delta("sec")).await;
        add(&s, "s", 4, Some(1), delta("ond")).await;
        add(&s, "s", 5, Some(1), Event::TextDone {}).await;
        assert_eq!(s.turn_text_tail("s", 1, 100).await.unwrap(), "second");
        // 最后一个 text_done 之后又有 delta：取那些 delta。
        add(&s, "s", 6, Some(1), delta("third")).await;
        assert_eq!(s.turn_text_tail("s", 1, 100).await.unwrap(), "third");
        // 别的 turn 的文字不混进来。
        add(&s, "s", 7, Some(2), delta("other turn")).await;
        assert_eq!(s.turn_text_tail("s", 1, 100).await.unwrap(), "third");
        assert_eq!(s.turn_text_tail("s", 2, 100).await.unwrap(), "other turn");
    }

    #[tokio::test]
    async fn text_tail_cuts_on_a_char_boundary() {
        let (_d, s) = store().await;
        add(&s, "s", 1, Some(1), delta("ab你好")).await;
        // 8 字节：`ab` + 两个 3 字节字符；留 4 字节会落在字符中间，只剩 `好`。
        assert_eq!(s.turn_text_tail("s", 1, 4).await.unwrap(), "好");
        assert_eq!(s.turn_text_tail("s", 1, 5).await.unwrap(), "好");
        assert_eq!(s.turn_text_tail("s", 1, 6).await.unwrap(), "你好");
    }

    /// 往 `turn_id` 这一轮之前的某一轮里塞一行解析不了的事件：读到它 `json_extract` 就会报错。
    async fn poison(s: &Store, seq: u64, turn: u64, kind: &str) {
        sqlx::query("INSERT INTO events (session_id, seq, ts_ms, turn_id, kind, ref_id, event) VALUES ('s',?,1,?,?,NULL,'not json')")
            .bind(seq as i64)
            .bind(turn as i64)
            .bind(kind)
            .execute(&s.pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn text_tail_stops_early() {
        let (_d, s) = store().await;
        // 第 1 轮里有读不了的行；第 2 轮没有文字。读第 2 轮时，碰到第 1 轮的第一行（有效）就该停，读不到更早的坏行。
        poison(&s, 1, 1, "text_delta").await;
        add(&s, "s", 2, Some(1), delta("turn one")).await;
        add(&s, "s", 3, Some(1), Event::TextDone {}).await;
        assert_eq!(s.turn_text_tail("s", 2, 1000).await.unwrap(), "");
        add(&s, "s", 4, Some(2), delta("two")).await;
        assert_eq!(s.turn_text_tail("s", 2, 1000).await.unwrap(), "two");
        // 这一轮自己凑够字节数就停：同一轮里更早的坏行没读到。
        poison(&s, 10, 3, "text_delta").await;
        add(&s, "s", 11, Some(3), delta("aaaa")).await;
        add(&s, "s", 12, Some(3), delta("bbbb")).await;
        assert_eq!(s.turn_text_tail("s", 3, 4).await.unwrap(), "bbbb");
        // 比这一轮新的轮次不影响它。
        add(&s, "s", 20, Some(4), delta("later")).await;
        assert_eq!(s.turn_text_tail("s", 3, 4).await.unwrap(), "bbbb");
    }

    fn notice(code: &str) -> Event {
        Event::Notice {
            code: code.into(),
            level: anycon_protocol::NoticeLevel::Warning,
            message: "m".into(),
            model_from: None,
            model_to: None,
            resets_at_ms: None,
        }
    }

    #[tokio::test]
    async fn a_notice_is_found_in_its_own_turn_or_after_it_and_only_for_the_listed_codes() {
        let (_d, s) = store().await;
        let away = ["agent_disconnected", "agent_unavailable"];
        add(&s, "s", 1, Some(1), notice("agent_disconnected")).await;
        add(&s, "s", 2, Some(2), notice("model_fallback")).await;
        add(&s, "s", 3, Some(3), notice("agent_unavailable")).await;
        add(&s, "s", 4, Some(4), delta("x")).await;
        add(&s, "s", 5, Some(5), delta("y")).await;
        let t = |n: u64| Some(n);
        assert!(s.turn_has_notice("s", t(1), &away).await.unwrap());
        assert!(!s.turn_has_notice("s", t(2), &away).await.unwrap(), "a notice with another code");
        assert!(s.turn_has_notice("s", t(3), &away).await.unwrap());
        assert!(!s.turn_has_notice("s", t(4), &away).await.unwrap(), "earlier turns do not leak into this one");
        assert!(!s.turn_has_notice("s", t(5), &away).await.unwrap());
        assert!(!s.turn_has_notice("nobody", t(1), &away).await.unwrap());
        // 会话空闲时掉线：提示没有轮次，在第 5 轮的事件之后
        add(&s, "s", 6, None, notice("agent_disconnected")).await;
        assert!(s.turn_has_notice("s", t(5), &away).await.unwrap(), "an idle disconnect after the turn");
        // 之后又有一轮：新的一轮结束时，这条旧的提示在它之前
        add(&s, "s", 7, Some(6), delta("z")).await;
        assert!(!s.turn_has_notice("s", t(6), &away).await.unwrap());
        // 这一轮自己没有任何事件、位置不明：之前的没有轮次的提示不算它的
        let (_d2, s2) = store().await;
        add(&s2, "s", 1, None, notice("agent_disconnected")).await;
        assert!(!s2.turn_has_notice("s", t(7), &away).await.unwrap());
        // 没有结束过的一轮：会话里任何一条都算
        assert!(s.turn_has_notice("s", None, &away).await.unwrap());
        assert!(!s.turn_has_notice("s", None, &["nothing"]).await.unwrap());
    }

    #[tokio::test]
    async fn last_error_only_looks_at_its_own_turn() {
        let (_d, s) = store().await;
        add(&s, "s", 1, Some(1), error("old", None)).await;
        add(&s, "s", 2, Some(2), delta("no error here")).await;
        add(&s, "s", 3, Some(3), error("newer", None)).await;
        assert_eq!(s.turn_last_error("s", 2).await.unwrap(), None);
        assert_eq!(s.turn_last_error("s", 1).await.unwrap().unwrap().code, "old");
        assert_eq!(s.turn_last_error("s", 3).await.unwrap().unwrap().code, "newer");
    }

    #[tokio::test]
    async fn last_error_is_the_newest_of_the_turn() {
        let (_d, s) = store().await;
        add(&s, "s", 1, Some(1), error("first", None)).await;
        add(&s, "s", 2, Some(1), error("usage_limit", Some(12345))).await;
        add(&s, "s", 3, Some(2), error("other_turn", None)).await;
        let e = s.turn_last_error("s", 1).await.unwrap().unwrap();
        assert_eq!(e, TurnError { code: "usage_limit".into(), resets_at_ms: Some(12345) });
        assert_eq!(s.turn_last_error("s", 2).await.unwrap().unwrap().code, "other_turn");
        assert_eq!(s.turn_last_error("s", 3).await.unwrap(), None);
        assert_eq!(s.turn_last_error("other", 1).await.unwrap(), None);
    }

    #[tokio::test]
    async fn last_error_with_unparsable_json_is_none() {
        let (_d, s) = store().await;
        sqlx::query("INSERT INTO events (session_id, seq, ts_ms, turn_id, kind, ref_id, event) VALUES ('s',1,1,1,'error',NULL,'not json')")
            .execute(&s.pool)
            .await
            .unwrap();
        assert_eq!(s.turn_last_error("s", 1).await.unwrap(), None);
    }
}
