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
    if rewritten_by_history(command) {
        return Err(
            "命令里的 ! 会被 shell 历史展开改写(确认框显示的不是实际执行的内容),请放进单引号或改写命令",
        );
    }
    Ok(())
}

/// 交互式 bash/zsh 会不会在执行前拿历史记录改写这一行。单引号里和反斜杠后面的
/// `!` 不会;`^` 开头是上一条命令的替换。
fn rewritten_by_history(command: &str) -> bool {
    if command.starts_with('^') {
        return true;
    }
    let mut chars = command.chars().peekable();
    let (mut single, mut double) = (false, false);
    // `$'…'` 里反斜杠还能转义单引号。
    let mut ansi = false;
    let mut previous = ' ';
    while let Some(c) = chars.next() {
        match c {
            '\\' if !single || ansi => {
                chars.next();
            }
            '\'' if !double => {
                single = !single;
                ansi = single && previous == '$';
            }
            '"' if !single => double = !double,
            // `$!`、`${!name}` 是变量;后面跟空白、`=`、`(`、引号或行尾的不展开。
            '!' if !single && !matches!(previous, '$' | '{') => {
                let expands = chars.peek().is_some_and(|next| {
                    !next.is_whitespace() && !matches!(next, '=' | '(') && !(double && *next == '"')
                });
                if expands {
                    return true;
                }
            }
            _ => {}
        }
        previous = c;
    }
    false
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
    let line = before.trim_end();
    // 进度行("45%")也以 % 收尾,提示符的 % 前面不会紧挨着数字。
    let percentage = line
        .strip_suffix('%')
        .is_some_and(|rest| rest.ends_with(|c: char| c.is_ascii_digit()));
    after.trim().is_empty() && !percentage && line.ends_with(['$', '#', '%', '>'])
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

    /// 确认框里显示什么,shell 就得执行什么。
    #[test]
    fn commands_the_shell_would_rewrite_are_refused() {
        for bad in [
            "echo !!",
            "sudo !$",
            "rm !:2",
            "echo \"go!now\"",
            "echo \"it's !x\"",
            "^ls^rm",
        ] {
            assert!(check_command(bad).is_err(), "{bad}");
        }
        for ok in [
            "echo 'go!now'",
            "echo go\\!now",
            "[ a != b ] && ! grep x f",
            "echo $! ${!name}",
            "echo \"done!\"",
            "echo hi!",
            "echo $'a\\'!b'",
            "grep '^a' f",
        ] {
            assert!(check_command(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn a_percentage_is_not_a_prompt() {
        for no in ["45%", "Downloading 45%", " 3.5%"] {
            assert!(!is_shell_prompt(no, ""), "{no}");
        }
        for ok in ["h% ", "u@web1 ~ % ", "dir2 % "] {
            assert!(is_shell_prompt(ok, ""), "{ok}");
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
