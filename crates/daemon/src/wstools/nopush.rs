//! 镜像 agent 的「不 push、不开 PR」匹配器（docs/spec/daemon.md § 29.15）。
//!
//! 会话打开 `no_push` 选项时，工具门在放行判断之前用 [`blocks`] 看命令工具的命令：命中就不问人、不执行。
//! 它是纯函数，不做任何 I/O，也不记录命令。
//!
//! 这是护栏，不是边界，按命令模式匹配，不解析 shell 的语法。**能认出的**：
//!
//! - 行尾续行（反斜杠或反引号后紧跟换行）先换成一个空格；
//! - 切段切两遍，任何一遍里有一段命中就算命中：第一遍按 `;`、`&`、`|`、`\n`、`\r` 切，第二遍在此之外再按
//!   `(`、`)`、`{`、`}` 和反引号切（子 shell、命令替换、函数体、PowerShell 脚本块）；引号不解析。
//!   第一遍里段首的 `(`、`{`、`!`（单独成词或贴着第一个词）和段尾的 `)`、`}` 忽略；
//! - 判断命令名时取路径的最后一段（`/`、`\` 都算分隔），词两头的引号先去掉，大小写不分
//!   （`GIT`、`Git.EXE`、`"git"`、`'gh'`）；
//! - 段以包装词开头（`sudo`、`doas`、`env`、`time`、`xargs`、`cmd`、`wsl`，shell 关键字 `if`、`do`、`for`、
//!   `case`、`function`，PowerShell 的 `try`、`foreach`、`ForEach-Object`、`Start-Process` 等，或 `NAME=value`）时，
//!   它后面头两个是命令名的词各试一次（第一个可能是选项的值，如 `sudo -u git git push`），
//!   包装词自己的选项和参数不逐个认；否则只有第一个词可以是命令名；
//! - 不带包装词时，第一个词以引号开头而没有以引号结尾，命令名是带空格的路径，算到以那个引号结尾的词，
//!   最多 16 个词（`"C:/Program Files/Git/cmd/git.exe" push`）；
//! - `git`：`-C`、`-c`、`--git-dir`、`--work-tree`、`--namespace`、`--config-env`、`--attr-source`（不带 `=` 时）
//!   连同后一个词跳过，值以引号开头而没有闭合时一直跳到闭合它的词；别的 `-` 开头的词各跳过一个；
//!   跳过的词最多 64 个，超了算没命中；之后是 `push`，或者是 `subtree` 而它后面（跳过 `-` 开头的词之后）是 `push`，命中；
//! - `gh`：跳过 `-` 开头的词（`-R`、`--repo` 连同后一个词），之后是 `pr`，再同样跳过，之后是 `create`、`new`
//!   或 `merge` 就命中；
//! - 没加引号的 Windows 路径（`C:\Program Files\Git\cmd\git.exe push`）按空白切词会断开：
//!   以盘符开头（后面是 `\` 或 `/`）、自己不是命令名的词，和它后面 8 个词以内第一个带 `\` 或 `/`、
//!   又是命令名的词算同一个命令名。
//!
//! **多挡的**（接受）：分段不看引号，所以引号里的文字被分隔符或括号切出来之后长得像推送命令时也会命中
//! （`echo "(git push)"`、heredoc 正文里单独一行的 `git push`）；包装词后面任何位置的 `git push`
//! 都命中（`sudo echo git push`）；`git push --dry-run` 也挡。
//!
//! **挡不住的**：
//!
//! - 把命令当成带引号的字符串交给另一层 shell（`sh -c "git push"`、`bash -lc …`、`pwsh -Command …`、`cmd /c "…"`）；
//! - 给命令名加转义的写法（`g\it push`）；
//! - 变量或命令替换拼出来的命令名；
//! - 脚本里或别的程序里再调 `git`、`gh`；
//! - 别名、shell 函数；
//! - `gh api` 直接调 REST，`curl` 等别的工具。
//!
//! 实现对输入长度是线性的：两遍扫描，每处向前看都有上界。

/// 命令是不是会推送或者开、合并 PR。
pub fn blocks(command: &str) -> bool {
    let joined = join_continuations(command);
    joined.split([';', '&', '|', '\n', '\r']).any(segment_blocks)
        || joined.split([';', '&', '|', '\n', '\r', '(', ')', '{', '}', '`']).any(segment_blocks)
}

/// 命令前面可以带的包装词和 shell 关键字（小写）。
const WRAPPERS: [&str; 33] = [
    "sudo",
    "doas",
    "command",
    "exec",
    "eval",
    "env",
    "nohup",
    "time",
    "timeout",
    "nice",
    "setsid",
    "xargs",
    "caffeinate",
    "noglob",
    "wsl",
    "cmd",
    "cmd.exe",
    "if",
    "then",
    "elif",
    "else",
    "do",
    "while",
    "until",
    "for",
    "case",
    "function",
    "try",
    "finally",
    "foreach",
    "foreach-object",
    "measure-command",
    "start-process",
];

/// 盘符路径的命令名最多跨过后面几个词。
const PATH_WORDS: usize = 8;

/// 带引号的命令名最多包含几个词。
const QUOTED_WORDS: usize = 16;

/// 包装词后面最多试几个是命令名的词。
const WRAPPED_CANDIDATES: usize = 2;

/// `git` 的全局选项和 `subtree` 之后最多跳过几个词。
const GIT_SKIP_LIMIT: usize = 64;

/// `git` 的这些全局选项不写 `=` 时，后面一个词是它的值。
const GIT_VALUE_OPTIONS: [&str; 7] =
    ["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env", "--attr-source"];

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Git,
    Gh,
}

/// 反斜杠或反引号后面紧跟换行（`\n` 或 `\r\n`）换成一个空格。
fn join_continuations(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' || c == '`' {
            let mut ahead = chars.clone();
            let newline = match ahead.next() {
                Some('\n') => true,
                Some('\r') => ahead.next() == Some('\n'),
                _ => false,
            };
            if newline {
                chars = ahead;
                out.push(' ');
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// 去掉词两头的引号。
fn unquote(word: &str) -> &str {
    word.trim_matches(['"', '\''])
}

fn segment_blocks(segment: &str) -> bool {
    let segment = segment.trim_end_matches(|c: char| c.is_whitespace() || c == ')' || c == '}');
    let mut words: Vec<&str> = segment.split_whitespace().collect();
    // 段首的 `(`、`{`、`!`：单独成词的丢掉，贴着第一个词的剥掉。找到第一个剥完还不空的词，从那里切片
    let Some(start) = words.iter().position(|w| !w.trim_start_matches(['(', '{', '!']).is_empty()) else {
        return false;
    };
    let words = &mut words[start..];
    words[0] = words[0].trim_start_matches(['(', '{', '!']);
    let first = unquote(words[0]);
    let wrapped = is_assignment(first) || WRAPPERS.contains(&first.to_ascii_lowercase().as_str());
    if !wrapped {
        return match command_at(words, 0, true) {
            Some((tool, next)) => tool_blocks(tool, &words[next..]),
            None => false,
        };
    }
    // 带包装词时试它后面头两个是命令名的词（第一个可能是某个选项的值）
    let mut at = 1;
    for _ in 0..WRAPPED_CANDIDATES {
        let mut found = None;
        while at < words.len() {
            if let Some(hit) = command_at(words, at, false) {
                found = Some(hit);
                break;
            }
            at += 1;
        }
        let Some((tool, next)) = found else { return false };
        if tool_blocks(tool, &words[next..]) {
            return true;
        }
        at = next;
    }
    false
}

fn tool_blocks(tool: Tool, rest: &[&str]) -> bool {
    match tool {
        Tool::Git => git_blocks(rest),
        Tool::Gh => gh_blocks(rest),
    }
}

/// `words[at]` 是不是命令名 `git` / `gh`，是的话返回种类和命令名之后第一个词的下标。
/// 带空格的路径被切成了几个词，命令名算到收尾的那一个。`quoted` 为真时认带引号、带空格的路径
/// （只用于不带包装词的段首）。
fn command_at(words: &[&str], at: usize, quoted: bool) -> Option<(Tool, usize)> {
    let raw = *words.get(at)?;
    if quoted {
        if let Some(q) = raw.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            if raw.len() == 1 || !raw.ends_with(q) {
                let end = words.len().min(at + QUOTED_WORDS);
                let close = (at + 1..end).find(|&i| words[i].ends_with(q))?;
                let name = words[at..=close].join(" ");
                return tool_of(unquote(&name)).map(|tool| (tool, close + 1));
            }
        }
    }
    let word = unquote(raw);
    if let Some(tool) = tool_of(word) {
        return Some((tool, at + 1));
    }
    if !is_drive_path(word) {
        return None;
    }
    let end = words.len().min(at + 1 + PATH_WORDS);
    (at + 1..end).find_map(|i| {
        let w = unquote(words[i]);
        if w.contains(['\\', '/']) {
            tool_of(w).map(|tool| (tool, i + 1))
        } else {
            None
        }
    })
}

/// 从 `i` 起跳过 `git` 的全局选项，返回第一个不是选项的词的下标；跳过的词超过上限返回 `None`。
fn skip_git_options(rest: &[&str], mut i: usize, skipped: &mut usize) -> Option<usize> {
    while let Some(word) = rest.get(i) {
        let step = if GIT_VALUE_OPTIONS.contains(word) {
            1 + value_words(rest, i + 1)
        } else if word.starts_with('-') {
            1
        } else {
            break;
        };
        *skipped += step;
        if *skipped > GIT_SKIP_LIMIT {
            return None;
        }
        i += step;
    }
    Some(i)
}

/// `rest[i]` 是选项的值时占几个词：以引号开头而没有闭合的，一直到闭合它的词；没有闭合就算到结尾。
/// 没有这个词时是 0。
fn value_words(rest: &[&str], i: usize) -> usize {
    let Some(word) = rest.get(i) else { return 0 };
    let Some(q) = word.chars().next().filter(|c| matches!(c, '"' | '\'')) else { return 1 };
    if word.len() > 1 && word.ends_with(q) {
        return 1;
    }
    match rest[i + 1..].iter().position(|w| w.ends_with(q)) {
        Some(n) => n + 2,
        None => rest.len() - i,
    }
}

/// `git` 后面：跳过全局选项之后是 `push`，或者是 `subtree` 加（跳过 `-` 开头的词之后的）`push`。
fn git_blocks(rest: &[&str]) -> bool {
    let mut skipped = 0;
    let Some(i) = skip_git_options(rest, 0, &mut skipped) else { return false };
    match rest.get(i) {
        Some(&"push") => true,
        Some(&"subtree") => {
            let mut j = i + 1;
            while rest.get(j).is_some_and(|w| w.starts_with('-')) {
                skipped += 1;
                if skipped > GIT_SKIP_LIMIT {
                    return false;
                }
                j += 1;
            }
            rest.get(j) == Some(&"push")
        }
        _ => false,
    }
}

/// `gh` 后面：`pr`，然后 `create`、`new` 或 `merge`，之间可以有选项。
fn gh_blocks(rest: &[&str]) -> bool {
    let after_pr = skip_gh_options(rest, 0);
    if rest.get(after_pr) != Some(&"pr") {
        return false;
    }
    let verb = skip_gh_options(rest, after_pr + 1);
    matches!(rest.get(verb), Some(&("create" | "new" | "merge")))
}

fn skip_gh_options(rest: &[&str], mut i: usize) -> usize {
    while let Some(word) = rest.get(i) {
        if *word == "-R" || *word == "--repo" {
            i += 2;
        } else if word.starts_with('-') {
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// `NAME=value`。
fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `X:\…` 或 `X:/…`。
fn is_drive_path(word: &str) -> bool {
    let b = word.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// 词本身是 `git` / `gh`，或路径的最后一段是它们或带 `.exe`，不分大小写。
fn tool_of(word: &str) -> Option<Tool> {
    let last = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    match last.strip_suffix(".exe").unwrap_or(&last) {
        "git" => Some(Tool::Git),
        "gh" => Some(Tool::Gh),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::blocks;

    #[test]
    fn push_and_pull_request_commands_are_blocked() {
        for command in [
            "git push",
            "git push origin main",
            "git -C repo push",
            "git -c http.proxy=x push -f",
            "git --no-pager push",
            "/usr/bin/git push",
            r"C:\Program Files\Git\cmd\git.exe push",
            r"c:\tools\GIT.EXE push",
            "GIT_SSH_COMMAND=ssh git push",
            "env GIT_TRACE=1 git push",
            "sudo git push",
            "cd repo && git push",
            "make test; git push",
            "git add . && git commit -m x && git push",
            "echo hi\ngit push origin HEAD",
            "false || git push",
            "sleep 1 & git push",
            "git status | git push",
            "gh pr create --fill",
            "gh pr new",
            "gh pr merge 12 --squash",
            "/opt/homebrew/bin/gh pr create",
            "if git push; then echo ok; fi",
            "! git push",
            "(git push)",
            "{ git push; }",
            "env -i git push",
            "env -u X git push",
            "sudo -E git push",
            "sudo -u deploy git push",
            "time -p git push",
            "timeout 60 git push",
            "nice -n 10 git push",
            "xargs git push",
            "nohup git push &",
            "command git push",
            "exec git push",
            "git --git-dir .git push",
            "git --git-dir=.git push",
            "git --work-tree x push",
            "git --namespace n push",
            "GIT push",
            "Git.EXE push",
            "git.exe push",
            "\"git\" push",
            "'git' push",
            "git -C repo \\\npush",
            "git -C repo \\\r\npush",
            "git -C repo `\npush",
            "a\rgit push",
            "gh -R o/r pr create",
            "gh pr --repo o/r create",
            "gh pr -R o/r merge 3",
            "GH pr new",
            "gh.exe pr create",
            r"C:\tools\gh.exe pr merge",
            r#"& "C:\Program Files\Git\cmd\git.exe" push"#,
        ] {
            assert!(blocks(command), "{command:?} should be blocked");
        }
    }

    #[test]
    fn wrappers_quoting_subshells_and_script_blocks_are_blocked() {
        let drive_8th = format!(r"C:\a {}Git\git.exe push", "w ".repeat(7));
        for command in [
            "sudo -u git git push",
            "GIT=/usr/bin/git git push",
            "git -C 'my repo' push",
            r#"git -C "C:\Users\me\My Project" push"#,
            r#"git -C "$(git rev-parse --show-toplevel)" push"#,
            "git --config-env http.extraheader=TOK push",
            "git --attr-source HEAD push",
            "git subtree push --prefix=x origin main",
            "x=$(git push)",
            "echo `git push`",
            "try { git push } catch {}",
            "foreach ($r in $repos) { git -C $r push }",
            "$repos | ForEach-Object { git -C $_ push }",
            "Measure-Command { git push }",
            "if (git push) { echo ok }",
            "case x in y) git push;; esac",
            "function f { git push; }",
            "f() { git push; }",
            "for i in 1 2; do git push; done",
            "doas git push",
            "setsid git push",
            "eval git push",
            "caffeinate -i git push",
            "wsl git push",
            "cmd /c git push",
            "Start-Process git -ArgumentList push",
            r#"& "C:/Program Files/Git/cmd/git.exe" push"#,
            r#""/c/Program Files/Git/cmd/git" push"#,
            "C:/tools/git.exe push",
            "then git push",
            "elif git push; then",
            "else git push",
            "do git push",
            "while git push; do",
            "until git push; do",
            "!git push",
            "{git push;}",
            "'gh' pr create",
            "A=1 B=2 git push",
            r"C:/Program Files/Git/cmd/git.exe push",
            &drive_8th,
        ] {
            assert!(blocks(command), "{command:?} should be blocked");
        }
    }

    #[test]
    fn accepted_over_blocking_is_still_blocked() {
        // 故意多挡：引号不解析，括号和分隔符照切
        assert!(blocks(r#"echo "(git push)""#), "quoted text cut out by parentheses");
        // 故意多挡：包装词后面任何位置的 `git push`
        assert!(blocks("sudo echo git push"), "git push after a wrapper word");
        // 故意多挡：不看 `--dry-run`
        assert!(blocks("git push --dry-run"), "dry run");
        // 故意多挡：heredoc 正文里单独一行
        assert!(blocks("cat <<EOF\ngit push\nEOF"), "heredoc body line");
    }

    #[test]
    fn more_commands_that_are_not_pushes_are_not_blocked() {
        let drive_9th = format!(r"C:\a {}Git\git.exe push", "w ".repeat(8));
        for command in [
            "git commit -m \"explain git push flow\"",
            "git -C 'my repo' status",
            "git subtree pull --prefix=x origin main",
            "git config push.default simple",
            "git remote set-url --push origin x",
            "gh pr list --search \"create\"",
            "gh repo view",
            "time make -j8",
            "if [ -d .git ]; then git status; fi",
            "xargs rm < files",
            "env | grep GIT",
            "grep -r \"git push\" docs/",
            "npm run push",
            &drive_9th,
        ] {
            assert!(!blocks(command), "{command:?} should not be blocked");
        }
    }

    #[test]
    fn git_option_skipping_is_bounded() {
        let many = format!("git {}push", "-x ".repeat(70));
        assert!(!blocks(&many), "more than 64 skipped words means no match");
        let few = format!("git {}push", "-x ".repeat(60));
        assert!(blocks(&few), "60 skipped words still match");
    }

    #[test]
    fn other_commands_are_not_blocked() {
        for command in [
            "git status",
            "git log --grep push",
            "git commit -m \"push later\"",
            "echo git push",
            "git pull",
            "git stash push",
            "gh pr view",
            "gh pr list",
            "gh issue create",
            "cat push.sh",
            "./git-push-helper",
            "github push",
            r"C:\Program Files\Tools\other.exe push",
            "git",
            "",
            "   ",
            "git -C push status",
            "git --namespace push log",
            "gh -R push pr view",
            // 这两条没命中只是因为收尾的引号还粘在 `push"` 上，词不等于 `push`；分段本身不看引号
            "echo \"a; git push\"",
            "git commit -m \"x && git push\"",
            "time echo done",
            "sudo ls",
            "env FOO=1 make",
            "if true; then echo git; fi",
        ] {
            assert!(!blocks(command), "{command:?} should not be blocked");
        }
    }

    #[test]
    fn odd_inputs_do_not_panic() {
        let long = "git ".repeat(50_000);
        let long_path = format!("C:\\{}", "a\\ ".repeat(50_000));
        for command in [
            "",
            ";;;&&&|||",
            "\n\r\n\r",
            "\"",
            "'\"'\"",
            "\"\" '' \"'\"",
            "git -C",
            "git -c",
            "git --git-dir",
            "gh -R",
            "gh pr --repo",
            "env",
            "sudo",
            "(",
            "{ ! (",
            "\\",
            "`",
            "\\\r",
            "C:\\",
            "C:\\ git",
            "é git push ü",
            &long,
            &long_path,
        ] {
            let _ = blocks(command);
        }
        // 长输入必须是线性的：256 KiB 的重复词在 2 秒内完成（CI 上留足余量）
        for unit in ["( ", "{ ", "! ", "(", "git -C ", "sudo ", "\"a ", "C:\\ "] {
            let input = unit.repeat(256 * 1024 / unit.len());
            let started = std::time::Instant::now();
            let _ = blocks(&input);
            assert!(started.elapsed() < std::time::Duration::from_secs(2), "{unit:?} repeated is too slow");
        }
    }
}
