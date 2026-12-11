//! 源工具事件的放行记录和工作区工具的保留前缀。

use std::collections::{HashMap, VecDeque};

pub(super) const WORKSPACE_EVENT_PREFIX: &str = "anycon_ws_";

pub(super) const LIMIT: usize = 4096;

#[derive(Default)]
pub(super) struct ToolEventIds {
    // 按首次放行的顺序淘汰旧记录；已结束的调用不再接受输出。
    source: HashMap<String, bool>,
    source_order: VecDeque<String>,
}

impl ToolEventIds {
    pub fn admit_source(&mut self, id: &str) {
        if let Some(open) = self.source.get_mut(id) {
            *open = true;
            return;
        }
        if self.source.len() == LIMIT {
            self.source.remove(&self.source_order.pop_front().unwrap());
        }
        self.source.insert(id.into(), true);
        self.source_order.push_back(id.into());
    }

    pub fn accepts_output(&self, id: &str) -> bool {
        self.source.get(id) == Some(&true)
    }

    pub fn close_source(&mut self, id: &str) {
        if let Some(open) = self.source.get_mut(id) {
            *open = false;
        }
    }

    pub fn end_turn(&mut self) {
        self.source.values_mut().for_each(|open| *open = false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_table_evicts_the_oldest_call() {
        let mut ids = ToolEventIds::default();
        for n in 0..=LIMIT {
            ids.admit_source(&n.to_string());
        }
        assert_eq!((ids.source.len(), ids.source_order.len()), (LIMIT, LIMIT));
        assert!(!ids.accepts_output("0"));
        assert!(ids.accepts_output(&LIMIT.to_string()));
    }
}
