//! agent 往用户终端里输入之前的判定。提示符形态是启发式的:宁可误拒。

/// 能原样敲进终端的命令:单行、没有任何控制字符。确认框里显示的就是全部内容。
pub(crate) fn check_command(command: &str) -> Result<(), &'static str> {
    if command.trim().is_empty() {
        return Err("命令为空");
    }
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if command.chars().any(breaks) {
        return Err("命令必须是单行,不能含换行、Tab 等控制字符");
    }
    Ok(())
}

/// 用户发出这串字节之后,当前行是否还有没提交的输入。只有回车、Ctrl-C、Ctrl-U
/// 结尾算干净。
pub(crate) fn line_dirty_after(previous: bool, bytes: &[u8]) -> bool {
    match bytes.last() {
        None => previous,
        Some(last) => !matches!(last, b'\r' | 0x03 | 0x15),
    }
}

/// 光标行像一个空的 shell 提示符:光标右边没有东西,左边以 `$ # % >` 结尾。
pub(crate) fn is_shell_prompt(before: &str, after: &str) -> bool {
    after.trim().is_empty() && before.trim_end().ends_with(['$', '#', '%', '>'])
}

/// 光标行在向用户要输入(口令、确认)。
pub(crate) fn is_waiting_for_input(before: &str) -> bool {
    let line = before.trim_end().to_lowercase();
    let secret = [
        "password",
        "passphrase",
        "verification code",
        "密码",
        "口令",
        "验证码",
    ];
    let asks_secret = line.ends_with([':', '：']) && secret.iter().any(|word| line.contains(word));
    let asks_yes_no = ["[y/n]", "[y/n]:", "[y/n]?", "(y/n)", "(y/n)?"]
        .iter()
        .any(|end| line.ends_with(end))
        || (line.ends_with('?') && line.contains("(yes/no"));
    asks_secret || asks_yes_no
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_must_be_one_line_without_control_chars() {
        assert!(check_command("ls -la /tmp; echo $?").is_ok());
        assert!(check_command("echo 中文").is_ok());
        for bad in [
            "",
            "   ",
            "ls\n",
            "a\rb",
            "a\tb",
            "a\x1b[Ab",
            "a\x03",
            "a\u{2028}b",
            "a\u{85}b",
        ] {
            assert!(check_command(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn line_is_clean_only_after_enter_ctrl_c_or_ctrl_u() {
        assert!(line_dirty_after(false, b"r"));
        assert!(line_dirty_after(true, b"\x7f")); // 退格删光仍算脏
        assert!(line_dirty_after(false, b"\x1b[A")); // 历史回溯
        assert!(line_dirty_after(false, b"ls\rrm ")); // 多行粘贴停在半行
        for clean in [&b"\r"[..], b"\x03", b"\x15", b"ls\r"] {
            assert!(!line_dirty_after(true, clean));
        }
        assert!(line_dirty_after(true, b""));
    }

    #[test]
    fn shell_prompt_shape() {
        for ok in ["host$ ", "root@h:/# ", "h% ", "PS C:\\> ", "$"] {
            assert!(is_shell_prompt(ok, ""), "{ok}");
        }
        assert!(!is_shell_prompt("host$ rm", "")); // 行上有内容
        assert!(!is_shell_prompt("host$ ", "[main]")); // RPROMPT / 建议灰字
        for no in ["Password: ", "Continue? [y/N] ", "", "   "] {
            assert!(!is_shell_prompt(no, ""), "{no}");
        }
    }

    #[test]
    fn input_prompts_are_recognised() {
        for ok in [
            "[sudo] password for a: ",
            "Enter passphrase for key 'x':",
            "密码：",
            "Proceed? [y/N] ",
            "(yes/no)? ",
            "Are you sure (yes/no/[fingerprint])? ",
        ] {
            assert!(is_waiting_for_input(ok), "{ok}");
        }
        for no in ["host$ ", "Downloading:", "Total: ", ""] {
            assert!(!is_waiting_for_input(no), "{no}");
        }
    }
}
