//! 分段读取 JSONL。长行只积累归属字段和用户预览需要的有限字段。

use std::io::{self, BufRead};
use std::time::Instant;

use serde_json::Value;

use crate::common::native::excerpt;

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
    pub(super) preview: Option<String>,
    user: bool,
    meta: bool,
    invalid: bool,
}

impl Ownership {
    pub(super) fn is_user(&self) -> bool {
        self.user && !self.meta
    }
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
    Meta,
    RowType,
    Message,
    Content,
    BlockType,
    BlockText,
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

    fn preview(mut self) -> Option<String> {
        if !self.overflow {
            return serde_json::from_slice::<String>(&self.bytes).ok().and_then(|text| excerpt(&text));
        }
        // 最后一个字符可能是 UTF-8 或 JSON 转义的半截，最多退到一个代理对的开头。
        for _ in 0..=12 {
            self.bytes.push(b'"');
            if let Ok(text) = serde_json::from_slice::<String>(&self.bytes) {
                return excerpt(&text);
            }
            self.bytes.truncate(self.bytes.len() - 2);
        }
        None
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
    message: bool,
    content: bool,
    block: bool,
    block_is_text: bool,
    block_text: Option<String>,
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
            if self.previous == b':' {
                if let Some(field) = self.field.take() {
                    match (field, byte) {
                        (Field::Sidechain | Field::Meta, b'f' | b't') => {
                            let mut fragment = Fragment::new(field);
                            fragment.push(byte);
                            self.fragment = Some(fragment);
                            continue;
                        }
                        (
                            Field::Cwd | Field::SessionId | Field::RowType | Field::BlockType | Field::BlockText,
                            b'"',
                        )
                        | (Field::Content, b'"')
                            if self.ownership.preview.is_none()
                                || !matches!(field, Field::BlockText | Field::Content) =>
                        {
                            self.fragment = Some(Fragment::new(field));
                        }
                        (Field::Message, b'{') => self.message = true,
                        (Field::Content, b'[') => self.content = true,
                        (Field::Cwd | Field::SessionId | Field::Sidechain, _) => self.ownership.invalid = true,
                        _ => {}
                    }
                }
            } else if matches!(self.previous, b'{' | b',')
                && byte == b'"'
                && (self.depth == 1 || (self.depth == 2 && self.message) || (self.depth == 4 && self.block))
            {
                self.fragment = Some(Fragment::new(Field::Key));
            }
            match byte {
                b'"' => {
                    self.quoted = true;
                    if let Some(fragment) = &mut self.fragment {
                        fragment.push(byte);
                    }
                }
                b'{' | b'[' => {
                    if self.depth == 3 && self.content && byte == b'{' && self.ownership.preview.is_none() {
                        self.block = true;
                    }
                    self.depth += 1;
                }
                b'}' | b']' => {
                    match self.depth {
                        4 if self.block => {
                            if self.block_is_text {
                                self.ownership.preview = self.block_text.take();
                            }
                            self.block_text = None;
                            self.block_is_text = false;
                            self.block = false;
                        }
                        3 => self.content = false,
                        2 => self.message = false,
                        _ => {}
                    }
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
                    let key = serde_json::from_slice::<String>(bytes).ok();
                    match (self.depth, key.as_deref()) {
                        (1, Some("cwd")) => Some(Field::Cwd),
                        (1, Some("sessionId")) => Some(Field::SessionId),
                        (1, Some("isSidechain")) => Some(Field::Sidechain),
                        (1, Some("isMeta" | "isCompactSummary")) => Some(Field::Meta),
                        (1, Some("type")) => Some(Field::RowType),
                        (1, Some("message")) => Some(Field::Message),
                        (2, Some("content")) => Some(Field::Content),
                        (4, Some("type")) => Some(Field::BlockType),
                        (4, Some("text")) => Some(Field::BlockText),
                        _ => None,
                    }
                };
            }
            Field::Sidechain => {
                // 只有明确的 false 才能排除侧链。缺省的行没有这个字段。
                self.ownership.invalid |=
                    fragment.overflow || !matches!(serde_json::from_slice::<bool>(bytes), Ok(false));
            }
            Field::Meta => self.ownership.meta |= !matches!(serde_json::from_slice::<bool>(bytes), Ok(false)),
            Field::RowType => self.ownership.user = is_type(bytes, "user"),
            Field::BlockType => self.block_is_text = is_type(bytes, "text"),
            Field::BlockText => self.block_text = fragment.preview(),
            Field::Content => self.ownership.preview = fragment.preview(),
            Field::Message => unreachable!("message is a container"),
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

fn is_type(bytes: &[u8], kind: &str) -> bool {
    serde_json::from_slice::<String>(bytes).is_ok_and(|value| value == kind)
}
