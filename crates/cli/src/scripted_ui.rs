//! 测试用的脚本化终端：实现 [`Ui`]，按脚本回答提示，记下说过的话和问过的问题。`enroll` 和 `init` 向导的测试共用。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::enroll::Ui;
use crate::error::{CliError, Result};

pub(crate) enum Answer {
    Text(String),
    /// 测试在别处才知道答案（比如批准之后才有的码）：阻塞等。
    Wait(Mutex<std::sync::mpsc::Receiver<String>>),
    Interrupt,
    /// 输入结束（Ctrl-D / stdin 被关掉）：和 `TermUi` 读到 0 字节时一样报错。
    Eof,
}

#[derive(Default)]
pub(crate) struct ScriptedUi {
    pub said: Mutex<Vec<String>>,
    pub qr: Mutex<Vec<String>>,
    /// （提示里应有的子串，答案）：按顺序，第一个子串匹配的取走。
    pub answers: Mutex<VecDeque<(&'static str, Answer)>>,
    pub asked: Mutex<Vec<String>>,
    pub unexpected: Mutex<Vec<String>>,
}

impl ScriptedUi {
    pub fn script(self, key: &'static str, a: Answer) -> Self {
        self.answers.lock().unwrap().push_back((key, a));
        self
    }
    pub fn text(self, key: &'static str, t: &str) -> Self {
        self.script(key, Answer::Text(t.into()))
    }
    fn answer(&self, prompt: &str) -> Result<String> {
        self.asked.lock().unwrap().push(prompt.to_string());
        let mut a = self.answers.lock().unwrap();
        let Some(i) = a.iter().position(|(k, _)| prompt.contains(k)) else {
            self.unexpected.lock().unwrap().push(prompt.to_string());
            return Err(CliError::general(format!("unexpected prompt {prompt:?}")));
        };
        let (_, ans) = a.remove(i).unwrap();
        drop(a);
        match ans {
            Answer::Text(t) => Ok(t),
            Answer::Wait(rx) => {
                rx.lock().unwrap().recv_timeout(Duration::from_secs(30)).map_err(|e| CliError::general(e.to_string()))
            }
            Answer::Interrupt => Err(CliError::interrupted()),
            Answer::Eof => Err(CliError::general("end of input")),
        }
    }
}

impl Ui for ScriptedUi {
    fn say(&self, msg: &str) {
        self.said.lock().unwrap().push(msg.to_string());
    }
    fn ask(&self, prompt: &str) -> Result<Zeroizing<String>> {
        self.answer(prompt).map(Zeroizing::new)
    }
    fn ask_secret(&self, prompt: &str) -> Result<Zeroizing<String>> {
        self.answer(prompt).map(Zeroizing::new)
    }
    fn show_qr(&self, payload: &str) {
        self.qr.lock().unwrap().push(payload.to_string());
    }
}
