//! 文本文件的编码和换行：读进来统一成 UTF-8、`\n` 换行，写回去时还原成文件原来的样子。
//!
//! 模型给的 `old_string` / `content` 用的是 `\n`；Windows 上的文件多半是 `\r\n`，有些带 BOM，少数是 UTF-16。
//! 不做这一层，多行的 `old_string` 在 `\r\n` 的文件里永远对不上，写回去又会把整个文件的换行改掉。
//!
//! - 认得的编码：UTF-8（带不带 BOM）、带 BOM 的 UTF-16 LE / BE。其余的、以及含 NUL 的 UTF-8，都当二进制；
//! - 换行按多数算：`\r\n` 比单独的 `\n` 多，这个文件就是 `\r\n` 的，写回去时全部写成 `\r\n`。混用的文件因此会被统一。

use std::borrow::Cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

/// 一个文本文件读进来的样子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decoded {
    /// UTF-8，换行统一成 `\n`，不含 BOM。
    pub text: String,
    pub encoding: Encoding,
    /// 文件原来用 `\r\n`。
    pub crlf: bool,
}

/// 把 `\r\n` 换成 `\n`。单独的 `\r` 不动。
pub(super) fn to_lf(s: &str) -> Cow<'_, str> {
    if s.contains("\r\n") {
        Cow::Owned(s.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(s)
    }
}

fn utf16(body: &[u8], little: bool) -> Option<String> {
    let (pairs, rest) = body.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|b| if little { u16::from_le_bytes(*b) } else { u16::from_be_bytes(*b) });
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

/// 文件内容 → 文本。不是认得的文本编码（二进制）返回 `None`。
pub(super) fn decode(bytes: &[u8]) -> Option<Decoded> {
    let (raw, encoding) = if let Some(body) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (std::str::from_utf8(body).ok()?.to_string(), Encoding::Utf8Bom)
    } else if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (utf16(body, true)?, Encoding::Utf16Le)
    } else if let Some(body) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (utf16(body, false)?, Encoding::Utf16Be)
    } else {
        (std::str::from_utf8(bytes).ok()?.to_string(), Encoding::Utf8)
    };
    if raw.contains('\0') {
        return None;
    }
    let crlf_count = raw.matches("\r\n").count();
    let lf_only = raw.matches('\n').count() - crlf_count;
    let crlf = crlf_count > lf_only;
    let text = to_lf(&raw).into_owned();
    Some(Decoded { text, encoding, crlf })
}

/// 文本（`\n` 换行）→ 要写进文件的字节，按给定的编码和换行。
pub(super) fn encode(text: &str, encoding: Encoding, crlf: bool) -> Vec<u8> {
    let text = to_lf(text);
    let text: Cow<'_, str> = if crlf { Cow::Owned(text.replace('\n', "\r\n")) } else { text };
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Encoding::Utf16Le => {
            let mut out = vec![0xFF, 0xFE];
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            out
        }
        Encoding::Utf16Be => {
            let mut out = vec![0xFE, 0xFF];
            out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_utf8_with_lf_round_trips_unchanged() {
        let d = decode("a\nb\n".as_bytes()).unwrap();
        assert_eq!((d.text.as_str(), d.encoding, d.crlf), ("a\nb\n", Encoding::Utf8, false));
        assert_eq!(encode(&d.text, d.encoding, d.crlf), b"a\nb\n");
    }

    #[test]
    fn crlf_files_are_read_as_lf_and_written_back_as_crlf() {
        let d = decode(b"a\r\nb\r\n").unwrap();
        assert_eq!((d.text.as_str(), d.crlf), ("a\nb\n", true));
        // 模型给的新内容是 `\n`，带进来的 `\r\n` 也不会变成 `\r\r\n`
        assert_eq!(encode("a\nX\r\nb\n", d.encoding, d.crlf), b"a\r\nX\r\nb\r\n");
    }

    #[test]
    fn the_majority_line_ending_wins_in_a_mixed_file() {
        assert!(!decode(b"a\nb\nc\r\n").unwrap().crlf);
        assert!(decode(b"a\r\nb\r\nc\n").unwrap().crlf);
        assert!(!decode(b"no newline").unwrap().crlf);
    }

    #[test]
    fn a_utf8_bom_is_stripped_and_restored() {
        let d = decode(b"\xEF\xBB\xBFhi\r\n").unwrap();
        assert_eq!((d.text.as_str(), d.encoding, d.crlf), ("hi\n", Encoding::Utf8Bom, true));
        assert_eq!(encode("hi\nthere\n", d.encoding, d.crlf), b"\xEF\xBB\xBFhi\r\nthere\r\n");
    }

    #[test]
    fn utf16_with_a_bom_round_trips_in_both_byte_orders() {
        for (bom, enc) in [([0xFFu8, 0xFE], Encoding::Utf16Le), ([0xFE, 0xFF], Encoding::Utf16Be)] {
            let bytes = encode("héllo 你好 😀\nx\n", enc, true);
            assert_eq!(bytes[..2], bom);
            let d = decode(&bytes).unwrap();
            assert_eq!((d.text.as_str(), d.encoding, d.crlf), ("héllo 你好 😀\nx\n", enc, true));
        }
    }

    #[test]
    fn binary_content_is_not_text() {
        assert!(decode(b"\x89PNG\r\n\x1a\n\x00\x00").is_none(), "invalid UTF-8");
        assert!(decode(b"abc\0def").is_none(), "NUL inside otherwise valid UTF-8");
        assert!(decode(b"\xFF\xFEa").is_none(), "odd number of bytes after a UTF-16 BOM");
        assert!(decode(&[0xFF, 0xFE, 0x00, 0xD8]).is_none(), "an unpaired surrogate");
    }

    #[test]
    fn an_empty_file_is_empty_text() {
        let d = decode(b"").unwrap();
        assert_eq!((d.text.as_str(), d.encoding, d.crlf), ("", Encoding::Utf8, false));
    }
}
