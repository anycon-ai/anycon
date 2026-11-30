//! 采样（ADR-68 第 6 条，docs/spec/hub.md § 8 `hub_samples`）：每 `timing.sample_interval`（默认 5 分钟，对齐到整点）
//! 往 `hub_samples` 写一行——此刻的在线计数、库里的总数、各计数器在这一段里的增量。表里只有总量。
//!
//! 读的时候（`GET /api/admin/series`）在进程里合并成大桶（[`bucket`]）：两个存储后端只需要一条普通的范围查询，
//! 不用各写一套聚合 SQL。

use serde::Serialize;

use super::CounterValues;

/// 采样保留多久（30 天），每小时清理一次。
pub const SAMPLE_RETENTION_MS: u64 = 30 * 24 * 3600 * 1000;
/// 保留天数（`/api/admin/status.config.sample_retention_days`）。
pub const SAMPLE_RETENTION_DAYS: u64 = SAMPLE_RETENTION_MS / (24 * 3600 * 1000);

/// `hub_samples` 的一行，也是 `GET /api/admin/series` 的一个点（合并后的桶也是这个形状，`ts_ms` 是桶的起点）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Sample {
    pub ts_ms: u64,
    pub online_accounts: u64,
    pub online_devices: u64,
    pub online_daemons: u64,
    pub online_clients: u64,
    pub connections: u64,
    pub previews: u64,
    pub accounts: u64,
    pub devices: u64,
    /// 各计数器在这一段里的增量。
    #[serde(flatten)]
    pub counters: CounterValues,
}

impl Sample {
    /// 把 `other` 并进同一个桶：在线计数和总数取最大值，计数器的增量求和。
    fn merge(&mut self, other: &Sample) {
        self.online_accounts = self.online_accounts.max(other.online_accounts);
        self.online_devices = self.online_devices.max(other.online_devices);
        self.online_daemons = self.online_daemons.max(other.online_daemons);
        self.online_clients = self.online_clients.max(other.online_clients);
        self.connections = self.connections.max(other.connections);
        self.previews = self.previews.max(other.previews);
        self.accounts = self.accounts.max(other.accounts);
        self.devices = self.devices.max(other.devices);
        self.counters.add(&other.counters);
    }
}

/// `GET /api/admin/series?range=` 的取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesRange {
    /// 24 小时，原始的 5 分钟一点。
    Day,
    /// 7 天，合成 1 小时一点。
    Week,
    /// 30 天，合成 4 小时一点。
    Month,
}

const HOUR_MS: u64 = 3600 * 1000;

impl SeriesRange {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            _ => None,
        }
    }

    /// 往回看多久。
    pub fn window_ms(self) -> u64 {
        match self {
            Self::Day => 24 * HOUR_MS,
            Self::Week => 7 * 24 * HOUR_MS,
            Self::Month => 30 * 24 * HOUR_MS,
        }
    }

    /// 一个点代表多长时间。
    pub fn step_ms(self) -> u64 {
        match self {
            Self::Day => 5 * 60 * 1000,
            Self::Week => HOUR_MS,
            Self::Month => 4 * HOUR_MS,
        }
    }

    /// 这个范围要不要合并（`24h` 直接给原始的行）。
    pub fn bucketed(self) -> bool {
        self != Self::Day
    }
}

/// 按 `step_ms` 合并（桶按 Unix 纪元对齐，`ts_ms` 是桶的起点）。输入按 `ts_ms` 升序，输出也是；没有数据的桶不出现。
pub fn bucket(samples: &[Sample], step_ms: u64) -> Vec<Sample> {
    let step = step_ms.max(1);
    let mut out: Vec<Sample> = Vec::new();
    for s in samples {
        let start = s.ts_ms - s.ts_ms % step;
        match out.last_mut() {
            Some(last) if last.ts_ms == start => last.merge(s),
            _ => out.push(Sample { ts_ms: start, ..*s }),
        }
    }
    out
}

/// `now_ms` 之后（不含）的下一个 `interval_ms` 整点。采样对齐到它，行的 `ts_ms` 就是它。
pub fn next_boundary(now_ms: u64, interval_ms: u64) -> u64 {
    let step = interval_ms.max(1);
    (now_ms / step + 1) * step
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts_ms: u64, online: u64, logins: u64) -> Sample {
        Sample {
            ts_ms,
            online_accounts: online,
            accounts: online * 10,
            counters: CounterValues { login_ok: logins, ..CounterValues::default() },
            ..Sample::default()
        }
    }

    #[test]
    fn buckets_take_the_max_of_gauges_and_the_sum_of_counters() {
        let five = 5 * 60 * 1000;
        let rows = [sample(0, 3, 1), sample(five, 7, 2), sample(11 * five, 2, 4), sample(12 * five, 1, 8)];
        let hourly = bucket(&rows, HOUR_MS);
        assert_eq!(hourly.len(), 2);
        assert_eq!((hourly[0].ts_ms, hourly[0].online_accounts, hourly[0].accounts), (0, 7, 70));
        assert_eq!(hourly[0].counters.login_ok, 1 + 2 + 4);
        // 第 12 个 5 分钟是下一个小时的开头
        assert_eq!((hourly[1].ts_ms, hourly[1].online_accounts, hourly[1].counters.login_ok), (HOUR_MS, 1, 8));
        // 空的桶不出现
        let sparse = bucket(&[sample(0, 1, 1), sample(5 * HOUR_MS + 1, 1, 1)], HOUR_MS);
        assert_eq!(sparse.iter().map(|s| s.ts_ms).collect::<Vec<_>>(), [0, 5 * HOUR_MS]);
        assert!(bucket(&[], HOUR_MS).is_empty());
    }

    #[test]
    fn ranges_and_boundaries() {
        assert_eq!(SeriesRange::parse("24h"), Some(SeriesRange::Day));
        assert_eq!(SeriesRange::parse("7d").map(SeriesRange::step_ms), Some(HOUR_MS));
        assert_eq!(SeriesRange::parse("30d").map(SeriesRange::step_ms), Some(4 * HOUR_MS));
        for bad in ["", "1h", "24H", "7 d"] {
            assert_eq!(SeriesRange::parse(bad), None, "{bad}");
        }
        assert_eq!(next_boundary(0, 300_000), 300_000);
        assert_eq!(next_boundary(299_999, 300_000), 300_000);
        assert_eq!(next_boundary(300_000, 300_000), 600_000);
        assert_eq!(SAMPLE_RETENTION_DAYS, 30);
    }

    #[test]
    fn a_sample_serializes_flat() {
        let json = serde_json::to_value(sample(5, 1, 2)).unwrap();
        assert_eq!(json["ts_ms"], 5);
        assert_eq!(json["login_ok"], 2);
        assert_eq!(json["pushes_failed"], 0);
        assert_eq!(json.as_object().unwrap().len(), 1 + 8 + 12);
    }
}
