//! `/metrics` 的 Prometheus 文本格式（exposition format 0.0.4）。只有 [`super::Counter`] 的计数、此刻的在线计数和
//! `anycon_hub_build_info{version,mode}`；标签里没有账号、设备、IP（ADR-68 第 8 条）。

use std::fmt::Write;

use super::{Counter, CounterValues};

/// 指标名的前缀。
const PREFIX: &str = "anycon_hub_";

/// `/metrics` 响应的 `Content-Type`。
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// 一个 gauge：名字（不带前缀）、说明、值。
pub struct Gauge {
    pub name: &'static str,
    pub help: &'static str,
    pub value: u64,
}

/// 标签值的转义：`\`、`"`、换行。
fn label_value(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

/// 拼出整个响应体。
pub fn render(counters: &CounterValues, gauges: &[Gauge], version: &str, mode: &str) -> String {
    let mut out = String::with_capacity(4096);
    for c in Counter::ALL {
        let name = format!("{PREFIX}{}_total", c.name());
        let _ = writeln!(out, "# HELP {name} {}", c.help());
        let _ = writeln!(out, "# TYPE {name} counter");
        let _ = writeln!(out, "{name} {}", counters.get(c));
    }
    for g in gauges {
        let name = format!("{PREFIX}{}", g.name);
        let _ = writeln!(out, "# HELP {name} {}", g.help);
        let _ = writeln!(out, "# TYPE {name} gauge");
        let _ = writeln!(out, "{name} {}", g.value);
    }
    let name = format!("{PREFIX}build_info");
    let _ = writeln!(out, "# HELP {name} Version and mode of this hub");
    let _ = writeln!(out, "# TYPE {name} gauge");
    let _ = writeln!(out, "{name}{{version=\"{}\",mode=\"{}\"}} 1", label_value(version), label_value(mode));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exposition_has_counters_gauges_and_build_info() {
        let counters = CounterValues { login_ok: 3, envelopes_forwarded: 9, ..CounterValues::default() };
        let gauges = [Gauge { name: "online_devices", help: "Devices online", value: 2 }];
        let text = render(&counters, &gauges, "1.2.3", "multi");
        assert!(text.contains("# TYPE anycon_hub_login_ok_total counter\nanycon_hub_login_ok_total 3\n"), "{text}");
        assert!(text.contains("anycon_hub_envelopes_forwarded_total 9\n"), "{text}");
        assert!(text.contains("anycon_hub_pushes_failed_total 0\n"), "{text}");
        assert!(text.contains("# TYPE anycon_hub_online_devices gauge\nanycon_hub_online_devices 2\n"), "{text}");
        assert!(text.ends_with("anycon_hub_build_info{version=\"1.2.3\",mode=\"multi\"} 1\n"), "{text}");
        // 每个样本行都是「名字 值」或「名字{标签} 值」，没有别的标签
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            assert!(line.starts_with(PREFIX), "{line}");
            assert!(!line.contains('{') || line.starts_with("anycon_hub_build_info{"), "{line}");
        }
        assert_eq!(label_value("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
