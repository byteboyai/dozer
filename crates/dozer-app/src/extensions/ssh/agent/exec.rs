//! 在已连接的会话上执行一条命令,并截断输出。

use dozer_panel_ssh::{
    EXEC_TIMEOUT_DEFAULT_SECS, EXEC_TIMEOUT_MAX_SECS, OUTPUT_CAP_BYTES, OUTPUT_HEAD_BYTES,
};

/// `exec` 超时秒数:缺省 60,限制在 1..=600。
pub(crate) fn clamp_timeout_secs(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(EXEC_TIMEOUT_DEFAULT_SECS)
        .clamp(1, EXEC_TIMEOUT_MAX_SECS)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CappedOutput {
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) omitted_bytes: usize,
}

fn is_utf8_continuation(b: u8) -> bool {
    b & 0b1100_0000 == 0b1000_0000
}

/// 超过 `OUTPUT_CAP_BYTES` 时保留开头 `OUTPUT_HEAD_BYTES` 与结尾
/// `OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES` 字节,中间换成一行省略标记。
///
/// 切点向内移到 UTF-8 字符边界,所以不会劈开多字节字符;`omitted_bytes` 是实际
/// 省略的字节数(`>= len - OUTPUT_CAP_BYTES`,纯 ASCII 时恰好相等)。解码为有损
/// 转换,非法 UTF-8 变成 U+FFFD,不会 panic。
#[cfg(test)]
fn cap_output(bytes: &[u8]) -> CappedOutput {
    cap_output_with_dropped(bytes, 0)
}

/// 同 [`cap_output`],但收集阶段已从 `bytes` 中间(保留的头尾之间)丢掉了
/// `already_dropped` 字节,一并计入省略数。
fn cap_output_with_dropped(bytes: &[u8], already_dropped: usize) -> CappedOutput {
    if bytes.len() <= OUTPUT_CAP_BYTES {
        return CappedOutput {
            text: String::from_utf8_lossy(bytes).into_owned(),
            truncated: false,
            omitted_bytes: 0,
        };
    }
    let mut head_end = OUTPUT_HEAD_BYTES;
    while head_end > 0 && is_utf8_continuation(bytes[head_end]) {
        head_end -= 1;
    }
    let mut tail_start = bytes.len() - (OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES);
    while tail_start < bytes.len() && is_utf8_continuation(bytes[tail_start]) {
        tail_start += 1;
    }
    let omitted_bytes = tail_start - head_end + already_dropped;
    let text = format!(
        "{}\n…省略 {} 字节…\n{}",
        String::from_utf8_lossy(&bytes[..head_end]),
        omitted_bytes,
        String::from_utf8_lossy(&bytes[tail_start..]),
    );
    CappedOutput {
        text,
        truncated: true,
        omitted_bytes,
    }
}

/// 单路输出在内存里的上限。
const STREAM_BUFFER_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 收集一路输出,内存有界。超过上限时丢弃中间部分而不是停止收集——日志类输出的结尾
/// 往往更重要,所以头尾都必须是真实的头尾,省略字节数也保持精确。
#[derive(Default)]
pub(super) struct StreamBuffer {
    bytes: Vec<u8>,
    dropped: usize,
}

impl StreamBuffer {
    pub(super) fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > STREAM_BUFFER_MAX_BYTES {
            // 头尾各留 `OUTPUT_CAP_BYTES`,都比 `cap_output` 最终要的多,因此它的
            // 切点总落在连续的真实数据里,字符边界判断不受拼接影响。
            let cut = OUTPUT_CAP_BYTES..self.bytes.len() - OUTPUT_CAP_BYTES;
            self.dropped += cut.len();
            self.bytes.drain(cut);
        }
    }

    pub(super) fn finish(&self) -> CappedOutput {
        cap_output_with_dropped(&self.bytes, self.dropped)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_timeout_defaults_and_bounds() {
        assert_eq!(clamp_timeout_secs(None), 60);
        assert_eq!(clamp_timeout_secs(Some(0)), 1);
        assert_eq!(clamp_timeout_secs(Some(30)), 30);
        assert_eq!(clamp_timeout_secs(Some(9999)), 600);
    }

    #[test]
    fn cap_output_keeps_head_and_tail_and_marks_the_gap() {
        let mut bytes = vec![b'a'; 16_384];
        bytes.extend(vec![b'm'; 70_000 - 16_384 - 49_152]);
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 70_000);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 70_000 - 65_536);
        let marker = format!("\n…省略 {} 字节…\n", 70_000 - 65_536);
        let (head, tail) = out.text.split_once(&marker).expect("marker present once");
        assert_eq!(head.len(), 16_384);
        assert!(head.bytes().all(|b| b == b'a'));
        assert_eq!(tail.len(), 65_536 - 16_384);
        assert!(tail.bytes().all(|b| b == b'z'));
    }

    #[test]
    fn cap_output_small_input_is_untouched() {
        let out = cap_output("hello 世界".as_bytes());
        assert_eq!(out.text, "hello 世界");
        assert!(!out.truncated);
        assert_eq!(out.omitted_bytes, 0);
        let exact = vec![b'x'; 65_536];
        assert!(!cap_output(&exact).truncated);
    }

    #[test]
    fn cap_output_never_splits_a_multibyte_char() {
        // 3 字节字符,两个切点都不会落在字符边界上。
        let s = "中".repeat(40_000);
        let out = cap_output(s.as_bytes());
        assert!(out.truncated);
        assert!(!out.text.contains('\u{FFFD}'));
        assert!(out.omitted_bytes >= s.len() - 65_536);
        assert!(out.omitted_bytes < s.len());
    }

    #[test]
    fn cap_output_at_the_edges_of_the_cap() {
        let empty = cap_output(b"");
        assert_eq!((empty.text.as_str(), empty.truncated), ("", false));
        let mut bytes = vec![b'a'; 16_384];
        bytes.push(b'm');
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 65_536 + 1);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 1);
        let (head, tail) = out.text.split_once("\n…省略 1 字节…\n").expect("marker");
        assert_eq!((head.len(), tail.len()), (16_384, 49_152));
        assert!(!head.contains('m') && !tail.contains('m'));
    }

    #[test]
    fn cap_output_moves_a_tail_start_inside_a_character_forward() {
        // 开头的切点正好在边界上,结尾的切点落在一个 3 字节字符的第二个字节。
        let text = format!("{}{}x", "a".repeat(16_384), "中".repeat(20_000));
        let out = cap_output(text.as_bytes());
        assert!(!out.text.contains('\u{FFFD}'));
        let (head, rest) = out.text.split_once("\n…").expect("marker");
        let (_, tail) = rest.split_once("…\n").expect("marker end");
        assert_eq!(head, "a".repeat(16_384));
        assert_eq!(tail.len(), 49_152 - 2);
        assert!(text.ends_with(tail));
        assert_eq!(out.omitted_bytes, text.len() - head.len() - tail.len());
    }

    #[test]
    fn cap_output_replaces_invalid_utf8() {
        let mut bytes = vec![0xFF, 0xFE, b'a'];
        let out = cap_output(&bytes);
        assert!(out.text.contains('\u{FFFD}'));
        bytes = vec![0xFF; 200_000];
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert!(out.text.contains('\u{FFFD}'));
    }

    #[test]
    fn stream_buffer_is_bounded_and_keeps_the_real_head_and_tail() {
        let chunk = vec![b'm'; 32_768];
        let mut buf = StreamBuffer::default();
        buf.push(b"HEAD");
        let mut total = 4;
        for _ in 0..400 {
            buf.push(&chunk);
            total += chunk.len();
            assert!(buf.bytes.len() <= STREAM_BUFFER_MAX_BYTES);
        }
        buf.push(b"TAIL");
        total += 4;
        assert!(total > 2 * STREAM_BUFFER_MAX_BYTES);
        let out = buf.finish();
        assert!(out.truncated);
        assert!(out.text.starts_with("HEAD") && out.text.ends_with("TAIL"));
        assert_eq!(out.omitted_bytes, total - OUTPUT_CAP_BYTES);
        assert!(
            out.text
                .contains(&format!("…省略 {} 字节…", out.omitted_bytes))
        );
    }

    #[test]
    fn stream_buffer_never_splits_a_multibyte_char_when_dropping() {
        let mut buf = StreamBuffer::default();
        let chunk = "中".repeat(10_000);
        for _ in 0..200 {
            buf.push(chunk.as_bytes());
        }
        assert!(buf.dropped > 0);
        assert!(!buf.finish().text.contains('\u{FFFD}'));
    }
}
