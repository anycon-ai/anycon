//! 分段读取 JSONL。长行只积累有限的顶层归属字段，跳过消息正文和嵌套字段。

use std::io::{self, BufRead};
use std::time::Instant;

use serde_json::Value;

const MAX_FRAGMENT: usize = 8 * 1024;

pub(super) enum Row {
    Short(Value),
    Long(Ownership),
    Ignored,
}

#[derive(Default)]
pub(super) struct Ownership {
    pub(super) cwd: Option<String>,
    pub(super) session_id: Option<String>,
    invalid: bool,
}

/// 读取一行。长行的 JSON 字符串和嵌套层级跨缓冲区继续，始终只保留首段及少量字段。
pub(super) fn read_row(reader: &mut impl BufRead, left: &mut u64, deadline: Instant) -> io::Result<Option<Row>> {
    let mut head = Vec::new();
    let mut long: Option<Scan> = None;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "native session scan timed out"));
        }
        let buf = reader.fill_buf()?;
        let available = buf.len().min(*left as usize);
        if available == 0 {
            return if *left == 0 || (long.is_none() && head.is_empty()) {
                // 到了扫描上限，不能把被截断的行当作完整记录。
                Ok(None)
            } else {
                Ok(Some(finish(&head, long)))
            };
        }
        let newline = buf[..available].iter().position(|&byte| byte == b'\n');
        let size = newline.unwrap_or(available);
        let bytes = &buf[..size];
        if let Some(scan) = &mut long {
            scan.push(bytes);
        } else if head.len() + size <= MAX_FRAGMENT {
            head.extend_from_slice(bytes);
        } else {
            let mut scan = Scan::default();
            scan.push(&head);
            scan.push(bytes);
            long = Some(scan);
        }
        let consumed = size + usize::from(newline.is_some());
        *left -= consumed as u64;
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(Some(finish(&head, long)));
        }
    }
}

fn finish(head: &[u8], long: Option<Scan>) -> Row {
    match long {
        Some(scan) if scan.depth == 0 && scan.root_closed && !scan.ownership.invalid => Row::Long(scan.ownership),
        Some(_) => Row::Ignored,
        None => serde_json::from_slice(head).map_or(Row::Ignored, Row::Short),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Key,
    Cwd,
    SessionId,
    Sidechain,
}

struct Fragment {
    field: Field,
    bytes: Vec<u8>,
    overflow: bool,
}

impl Fragment {
    fn new(field: Field) -> Self {
        Self { field, bytes: Vec::new(), overflow: false }
    }

    fn push(&mut self, byte: u8) {
        if self.bytes.len() < MAX_FRAGMENT {
            self.bytes.push(byte);
        } else {
            self.overflow = true;
        }
    }
}

#[derive(Default)]
struct Scan {
    depth: u32,
    root_closed: bool,
    quoted: bool,
    escaped: bool,
    previous: u8,
    field: Option<Field>,
    fragment: Option<Fragment>,
    ownership: Ownership,
}

impl Scan {
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.quoted {
                if let Some(fragment) = &mut self.fragment {
                    fragment.push(byte);
                }
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.quoted = false;
                    self.finish_fragment();
                    self.previous = b'"';
                }
                continue;
            }
            if self.fragment.is_some() {
                if matches!(byte, b',' | b'}') {
                    self.finish_fragment();
                } else {
                    self.fragment.as_mut().expect("checked").push(byte);
                    continue;
                }
            }
            if byte.is_ascii_whitespace() {
                continue;
            }
            if self.root_closed || (self.depth == 0 && byte != b'{') {
                self.ownership.invalid = true;
                continue;
            }
            if self.depth == 1 && self.previous == b':' {
                if let Some(field) = self.field.take() {
                    match (field, byte) {
                        (Field::Sidechain, b'f') | (Field::Sidechain, b't') => {
                            let mut fragment = Fragment::new(field);
                            fragment.push(byte);
                            self.fragment = Some(fragment);
                            continue;
                        }
                        (Field::Cwd | Field::SessionId, b'"') => {
                            self.fragment = Some(Fragment::new(field));
                        }
                        _ => self.ownership.invalid = true,
                    }
                }
            } else if self.depth == 1 && matches!(self.previous, b'{' | b',') && byte == b'"' {
                self.fragment = Some(Fragment::new(Field::Key));
            }
            match byte {
                b'"' => {
                    self.quoted = true;
                    if let Some(fragment) = &mut self.fragment {
                        fragment.push(byte);
                    }
                }
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        self.root_closed = byte == b'}';
                        self.ownership.invalid |= !self.root_closed;
                    }
                }
                _ => {}
            }
            self.previous = byte;
        }
    }

    fn finish_fragment(&mut self) {
        let Some(fragment) = self.fragment.take() else { return };
        let bytes = &fragment.bytes;
        match fragment.field {
            Field::Key => {
                self.field = if fragment.overflow {
                    None
                } else {
                    match serde_json::from_slice::<String>(bytes).ok().as_deref() {
                        Some("cwd") => Some(Field::Cwd),
                        Some("sessionId") => Some(Field::SessionId),
                        Some("isSidechain") => Some(Field::Sidechain),
                        _ => None,
                    }
                };
            }
            Field::Sidechain => {
                // 只有明确的 false 才能排除侧链。缺省的行没有这个字段。
                self.ownership.invalid |=
                    fragment.overflow || !matches!(serde_json::from_slice::<bool>(bytes), Ok(false));
            }
            Field::Cwd | Field::SessionId => {
                let field = match fragment.field {
                    Field::Cwd => &mut self.ownership.cwd,
                    _ => &mut self.ownership.session_id,
                };
                if field.is_some() || fragment.overflow {
                    self.ownership.invalid = true;
                } else {
                    match serde_json::from_slice(bytes) {
                        Ok(value) => *field = Some(value),
                        Err(_) => self.ownership.invalid = true,
                    }
                }
            }
        }
    }
}
