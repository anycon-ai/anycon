//! 各 agent 登录账号的用量窗口（docs/spec/daemon.md § 5.8）：节点上唯一的一份，按 agent 存在内存里。
//!
//! 两个来源写它：会话的 `turn_done.usage.limits`（顺带的，不花任何代价），和 [`anycon_agent_api::Adapter::account_usage`]
//! （要起一个 agent 进程，几秒）。后者只在有客户端来问、手里的数字又旧了的时候才读：没人看就不读。
//!
//! 这里只有「现在知道什么」和「该不该重读」，不起进程、不看时钟；起进程和通知在 `agents.rs`。时间用墙上时钟：窗口的恢复
//! 时间是墙上时钟的，机器睡过去的时间也要算进「旧了」。

use std::collections::BTreeMap;

use anycon_protocol::{AgentUsage, UsageWindow};

/// 手里的数字超过这么久算旧了。
const FRESH_MS: u64 = 5 * 60_000;
/// 两次读之间至少隔这么久，用户点「重新检测」也一样。
const MIN_GAP_MS: u64 = 30_000;
/// 连续读不到时间隔逐次加倍，到这里为止。
const MAX_BACKOFF_MS: u64 = 60 * 60_000;

#[derive(Default)]
struct Entry {
    limits: Vec<UsageWindow>,
    /// 最近一次得到用量的时间；`None` = 还没得到过，不告诉客户端。
    updated_at_ms: Option<u64>,
    /// 全部窗口都是新的的时间：读到了，或者会话报的窗口覆盖了知道的每一个。
    complete_at_ms: Option<u64>,
    /// 最近一次开始读的时间。
    tried_at_ms: Option<u64>,
    failures: u32,
    reading: bool,
    unsupported: bool,
}

#[derive(Default)]
pub struct UsageBook {
    agents: BTreeMap<String, Entry>,
}

/// 一次读的结果。
pub enum Outcome {
    Read(Vec<UsageWindow>),
    /// 读不到（超时、没登录、服务端限流…）：留着原来的数字，过一阵再读。
    Failed,
    /// 这个 agent 没有办法读：不再问。
    Unsupported,
}

/// 同一个窗口：长度相同、对同一个模型。会话里和主动读到的模型名大小写不一样（`opus` / `Opus`）。
fn same_window(a: &UsageWindow, b: &UsageWindow) -> bool {
    let model = |w: &UsageWindow| w.model.as_deref().map(str::to_lowercase);
    a.window_minutes == b.window_minutes && model(a) == model(b)
}

fn live(w: &UsageWindow, now: u64) -> bool {
    w.resets_at_ms.is_none_or(|t| t > now)
}

impl UsageBook {
    /// 告诉客户端的：恢复时间已经过了的窗口是上一个窗口的数，不给。
    pub fn view(&self, now: u64) -> Vec<AgentUsage> {
        self.agents
            .iter()
            .filter_map(|(id, e)| {
                let limits = e.limits.iter().filter(|w| live(w, now)).cloned().collect();
                Some(AgentUsage { id: id.clone(), limits, updated_at_ms: e.updated_at_ms? })
            })
            .collect()
    }

    /// 该读就占住（同一个 agent 同时只读一次）并返回 `true`，读完要调 [`UsageBook::finish`]。`force` = 用户要求重读。
    pub fn begin(&mut self, id: &str, force: bool, now: u64) -> bool {
        let e = self.agents.entry(id.to_string()).or_default();
        if e.reading || e.unsupported {
            return false;
        }
        // 时钟往回拨过：当作很久以前
        let age = |t: Option<u64>| t.map_or(u64::MAX, |t| now.checked_sub(t).unwrap_or(u64::MAX));
        let expired = e.limits.iter().any(|w| !live(w, now));
        let due = age(e.tried_at_ms) >= MIN_GAP_MS
            && match e.failures {
                _ if force => true,
                0 => expired || age(e.complete_at_ms) >= FRESH_MS,
                n => age(e.tried_at_ms) >= (FRESH_MS << n.min(4)).min(MAX_BACKOFF_MS),
            };
        if due {
            e.reading = true;
            e.tried_at_ms = Some(now);
        }
        due
    }

    /// 一次读结束。返回客户端看到的窗口变了没有。
    pub fn finish(&mut self, id: &str, outcome: Outcome, now: u64) -> bool {
        // 读的期间 agent 被关掉或换了命令（[`UsageBook::forget`]）：这个结果可能是另一个账号的，不要
        let Some(e) = self.agents.get_mut(id).filter(|e| e.reading) else { return false };
        e.reading = false;
        match outcome {
            Outcome::Read(limits) => {
                let changed = e.updated_at_ms.is_none() || e.limits != limits;
                e.limits = limits;
                e.updated_at_ms = Some(now);
                e.complete_at_ms = Some(now);
                e.failures = 0;
                changed
            }
            Outcome::Failed => {
                e.failures = e.failures.saturating_add(1);
                false
            }
            Outcome::Unsupported => {
                e.unsupported = true;
                false
            }
        }
    }

    /// 会话的 turn 结束时报的窗口。它不一定是全部（Claude Code 不报按模型的周窗口），所以按窗口替换，没提到的留着。
    /// 返回客户端看到的窗口变了没有。
    pub fn report(&mut self, id: &str, limits: &[UsageWindow], now: u64) -> bool {
        if limits.is_empty() {
            return false;
        }
        let e = self.agents.entry(id.to_string()).or_default();
        let kept: Vec<UsageWindow> =
            e.limits.iter().filter(|w| !limits.iter().any(|new| same_window(w, new))).cloned().collect();
        if kept.is_empty() {
            e.complete_at_ms = Some(now);
        }
        // 名字沿用已经知道的那个写法，免得两个来源轮流更新时来回变
        let named = limits.iter().map(|new| {
            let known = e.limits.iter().find(|w| same_window(w, new));
            UsageWindow { model: known.map_or_else(|| new.model.clone(), |w| w.model.clone()), ..new.clone() }
        });
        let mut merged: Vec<UsageWindow> = named.chain(kept).collect();
        merged.sort_by(|a, b| (&a.model, a.window_minutes).cmp(&(&b.model, b.window_minutes)));
        let changed = e.updated_at_ms.is_none() || e.limits != merged;
        e.limits = merged;
        e.updated_at_ms = Some(now);
        changed
    }

    /// agent 被关掉、换了命令或不在了：以前的数字可能是另一个账号的。返回客户端看到的变了没有。
    pub fn forget(&mut self, id: &str) -> bool {
        self.agents.remove(id).is_some_and(|e| e.updated_at_ms.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_800_000_000_000;
    const MIN: u64 = 60_000;

    fn w(minutes: u64, used: u32, resets_at: u64, model: Option<&str>) -> UsageWindow {
        UsageWindow {
            window_minutes: Some(minutes),
            used_percent: used,
            resets_at_ms: Some(resets_at),
            model: model.map(str::to_string),
        }
    }

    fn read(book: &mut UsageBook, limits: Vec<UsageWindow>, now: u64) -> bool {
        assert!(book.begin("a", false, now), "a read is due");
        book.finish("a", Outcome::Read(limits), now)
    }

    fn percents(book: &UsageBook, now: u64) -> Vec<(Option<String>, u32)> {
        book.view(now).into_iter().flat_map(|a| a.limits).map(|w| (w.model, w.used_percent)).collect()
    }

    #[test]
    fn a_read_is_due_when_nothing_is_known_and_again_after_five_minutes() {
        let mut b = UsageBook::default();
        assert!(b.begin("a", false, T));
        assert!(!b.begin("a", true, T), "one read at a time");
        assert!(b.view(T).is_empty(), "nothing is claimed before the first answer");
        assert!(b.finish("a", Outcome::Read(vec![w(300, 10, T + 99 * MIN, None)]), T + 4_000));
        assert!(!b.begin("a", false, T + 4 * MIN));
        assert!(b.begin("a", false, T + 4_000 + 5 * MIN));
        // 数字没变：不用通知
        assert!(!b.finish("a", Outcome::Read(vec![w(300, 10, T + 99 * MIN, None)]), T + 6 * MIN));
    }

    #[test]
    fn asking_for_a_refresh_skips_the_wait_but_not_the_minimum_gap() {
        let mut b = UsageBook::default();
        read(&mut b, vec![], T);
        assert!(!b.begin("a", true, T + 29_000));
        assert!(b.begin("a", true, T + 30_000));
    }

    #[test]
    fn a_window_that_has_reset_is_hidden_and_read_again_right_away() {
        let mut b = UsageBook::default();
        read(&mut b, vec![w(300, 90, T + MIN, None), w(10_080, 40, T + 999 * MIN, None)], T);
        assert_eq!(percents(&b, T), [(None, 90), (None, 40)]);
        assert!(!b.begin("a", false, T + MIN - 1));
        assert_eq!(percents(&b, T + MIN), [(None, 40)]);
        assert!(b.begin("a", false, T + MIN));
    }

    #[test]
    fn failures_keep_the_numbers_and_back_off_up_to_an_hour() {
        let mut b = UsageBook::default();
        read(&mut b, vec![w(300, 10, T + 9_999 * MIN, None)], T);
        let mut now = T + 5 * MIN;
        for wait in [10, 20, 40, 60, 60] {
            assert!(b.begin("a", false, now));
            assert!(!b.finish("a", Outcome::Failed, now));
            assert!(!b.begin("a", false, now + wait * MIN - 1), "waits {wait} minutes");
            now += wait * MIN;
        }
        assert_eq!(percents(&b, now), [(None, 10)]);
        assert!(b.begin("a", false, now));
        b.finish("a", Outcome::Read(vec![]), now);
        assert!(b.begin("a", false, now + 5 * MIN), "a success ends the back-off");
    }

    #[test]
    fn a_turn_updates_the_windows_it_mentions_and_postpones_the_read_only_when_it_covers_all() {
        let far = T + 9_999 * MIN;
        let mut b = UsageBook::default();
        read(&mut b, vec![w(300, 10, far, None), w(10_080, 40, far, None), w(10_080, 5, far, Some("Opus"))], T);
        // 只报账号级的两个：按模型的留着，它还会变旧，到点照读
        assert!(b.report("a", &[w(300, 12, far, None), w(10_080, 41, far, None)], T + 4 * MIN));
        assert_eq!(percents(&b, T + 4 * MIN), [(None, 12), (None, 41), (Some("Opus".into()), 5)]);
        assert!(b.begin("a", false, T + 5 * MIN));
        b.finish("a", Outcome::Failed, T + 5 * MIN);
        // 全报了（模型名大小写不同也是同一个窗口）：等于读过一次
        let mut b = UsageBook::default();
        read(&mut b, vec![w(300, 10, far, None), w(10_080, 5, far, Some("Opus"))], T);
        assert!(b.report("a", &[w(300, 12, far, None), w(10_080, 6, far, Some("opus"))], T + 4 * MIN));
        assert_eq!(percents(&b, T + 4 * MIN), [(None, 12), (Some("Opus".into()), 6)]);
        assert!(!b.begin("a", false, T + 8 * MIN));
        // 没报窗口的 turn 什么都不改
        assert!(!b.report("a", &[], T + 8 * MIN));
    }

    #[test]
    fn unsupported_agents_are_asked_once_and_a_forgotten_agent_drops_a_late_answer() {
        let mut b = UsageBook::default();
        assert!(b.begin("a", false, T));
        assert!(!b.finish("a", Outcome::Unsupported, T));
        assert!(!b.begin("a", true, T + 99 * MIN));
        assert!(b.view(T).is_empty());

        assert!(!b.forget("a"), "nothing was shown for it");
        assert!(b.begin("a", false, T + 99 * MIN));
        b.forget("a");
        assert!(!b.finish("a", Outcome::Read(vec![w(300, 1, T + 999 * MIN, None)]), T + 99 * MIN));
        assert!(b.view(T).is_empty());
    }
}
