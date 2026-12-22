//! 把任务面板与项目记忆的指引,以带标记的受管块写进各 agent 的
//! 用户级规则文件(`~/.claude/CLAUDE.md` 等),随 `dozer-mcp install/uninstall`
//! 一起装卸。
//!
//! 规则文件是用户手写的,所以:只碰自己标记之间的内容;标记不成对时拒绝写入;
//! 写入先落临时文件再原子替换,并且跟随符号链接(dotfiles 仓库常把它链出去);
//! 不在 GUI 的静默自动注册里调用,只由显式的命令行安装触发。

use std::path::{Path, PathBuf};

use crate::instructions::{MEMORY_PLAYBOOK, TODO_PLAYBOOK};

/// 受管块 `(标记名, 正文)`,按安装顺序;卸载按逆序,才能逐字还原原文。
const BLOCKS: [(&str, &str); 2] = [
    ("todo-guidance", TODO_PLAYBOOK),
    ("memory-guidance", MEMORY_PLAYBOOK),
];

fn begin_marker(product: &str, block: &str) -> String {
    format!("<!-- {product}:{block}:begin -->")
}

fn end_marker(product: &str, block: &str) -> String {
    format!("<!-- {product}:{block}:end -->")
}

/// 一个完整的受管块(含首尾标记,以换行结尾)。
pub fn managed_block(product: &str, block: &str, body: &str) -> String {
    format!(
        "{}\n{body}{}\n",
        begin_marker(product, block),
        end_marker(product, block)
    )
}

/// 标记的位置:`Ok(None)` = 没有受管块;`Ok(Some((开始, 结束)))` = 整块字节区间
/// (含结尾标记与其后的一个换行);`Err` = 标记残缺或次序不对,调用方不得改写。
fn find_block(text: &str, product: &str, block: &str) -> Result<Option<(usize, usize)>, String> {
    let (begin, end) = (begin_marker(product, block), end_marker(product, block));
    match (text.find(&begin), text.find(&end)) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) if b < e => {
            let mut stop = e + end.len();
            if text[stop..].starts_with('\n') {
                stop += 1;
            }
            Ok(Some((b, stop)))
        }
        _ => Err("规则文件里的 Dozer 标记不成对,拒绝改写".into()),
    }
}

/// 写入或更新受管块:已有则原地替换,没有则追加在文件末尾(与原文隔一个空行)。
pub fn upsert(text: &str, product: &str, block: &str, body: &str) -> Result<String, String> {
    let found = find_block(text, product, block)?;
    let block = managed_block(product, block, body);
    Ok(match found {
        Some((b, e)) => format!("{}{}{}", &text[..b], block, &text[e..]),
        None if text.trim().is_empty() => block,
        None => {
            let sep = if text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            format!("{text}{sep}{block}")
        }
    })
}

/// 移除受管块以及它前面为它加的那个空行;没有受管块则原样返回。
pub fn remove(text: &str, product: &str, block: &str) -> Result<String, String> {
    Ok(match find_block(text, product, block)? {
        Some((b, e)) => {
            let head = &text[..b];
            let head = head.strip_suffix("\n\n").map_or(head, |h| {
                // 保留原文自己的结尾换行,只拿掉我们加的那个空行。
                &text[..h.len() + 1]
            });
            let mut tail = &text[e..];
            // 块在文件开头、后面紧跟我们的另一个块:两块间的空行也是我们加的。
            if head.is_empty() && tail.starts_with(&format!("\n<!-- {product}:")) {
                tail = &tail[1..];
            }
            format!("{head}{tail}")
        }
        None => text.to_string(),
    })
}

/// 该 agent 的用户级规则文件。只列已确认读取全局规则文件的三家;其余没有已知
/// 位置的不写。环境变量 `<PRODUCT>_<AGENT>_RULES_FILE` 可整体改路径(测试用)。
pub fn rules_path_for(agent: &str, env_prefix: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let default = match agent {
        "claude" => PathBuf::from(&home).join(".claude").join("CLAUDE.md"),
        "codex" => PathBuf::from(&home).join(".codex").join("AGENTS.md"),
        "opencode" => PathBuf::from(&home)
            .join(".config")
            .join("opencode")
            .join("AGENTS.md"),
        _ => return None,
    };
    let env_name = format!("{env_prefix}_{}_RULES_FILE", agent.to_uppercase());
    Some(
        std::env::var(&env_name)
            .map(PathBuf::from)
            .unwrap_or(default),
    )
}

/// 安装或卸载受管块,返回进程退出码(0 成功,1 失败)。
pub fn apply(path: &Path, product: &str, install: bool) -> i32 {
    // 跟随符号链接写到真实文件上,别把 dotfiles 里的链接换成普通文件。
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = match std::fs::read_to_string(&target) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("读 {} 失败: {e}", path.display());
            return 1;
        }
    };
    let original = existing.clone().unwrap_or_default();
    let updated = if install {
        BLOCKS
            .iter()
            .try_fold(original.clone(), |text, (block, body)| {
                upsert(&text, product, block, body)
            })
    } else {
        BLOCKS
            .iter()
            .rev()
            .try_fold(original.clone(), |text, (block, _)| {
                remove(&text, product, block)
            })
    };
    let updated = match updated {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return 1;
        }
    };
    if existing.is_none() && !install {
        return 0; // 本来就没有这个文件,卸载无事可做
    }
    if existing.as_deref() == Some(updated.as_str()) {
        return 0; // 幂等:内容没变就不碰文件
    }
    if !install && updated.trim().is_empty() {
        // 文件里只剩我们写的块:连文件一起删,恢复到安装前。
        return match std::fs::remove_file(&target) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("删 {} 失败: {e}", path.display());
                1
            }
        };
    }
    write_atomically(&target, &updated)
}

fn write_atomically(target: &Path, text: &str) -> i32 {
    if let Some(parent) = target.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!("建目录失败: {e}");
        return 1;
    }
    let tmp = target.with_extension("dozer-tmp");
    let result = std::fs::write(&tmp, text)
        .and_then(|()| match std::fs::metadata(target) {
            Ok(meta) => std::fs::set_permissions(&tmp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&tmp, target));
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        eprintln!("写 {} 失败: {e}", target.display());
        return 1;
    }
    println!("{}: 已更新", target.display());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upsert_todo(text: &str, product: &str) -> Result<String, String> {
        upsert(text, product, "todo-guidance", TODO_PLAYBOOK)
    }

    fn remove_todo(text: &str, product: &str) -> Result<String, String> {
        remove(text, product, "todo-guidance")
    }

    #[test]
    fn upsert_appends_after_a_blank_line_and_is_idempotent() {
        let once = upsert_todo("# mine\nkeep me\n", "dozer").unwrap();
        assert!(once.starts_with("# mine\nkeep me\n\n<!-- dozer:todo-guidance:begin -->\n"));
        assert!(once.contains("add_todo"));
        assert_eq!(upsert_todo(&once, "dozer").unwrap(), once);
    }

    #[test]
    fn upsert_replaces_a_stale_block_in_place() {
        let stale = "top\n\n<!-- dozer:todo-guidance:begin -->\nold\n<!-- dozer:todo-guidance:end -->\nbottom\n";
        let out = upsert_todo(stale, "dozer").unwrap();
        assert!(out.starts_with("top\n\n<!-- dozer:todo-guidance:begin -->\n"));
        assert!(out.ends_with("<!-- dozer:todo-guidance:end -->\nbottom\n"));
        assert!(!out.contains("\nold\n"));
    }

    #[test]
    fn remove_restores_the_original_text() {
        for original in ["", "# mine\nkeep me\n", "no trailing newline", "a\n\n"] {
            let installed = upsert_todo(original, "dozer").unwrap();
            let removed = remove_todo(&installed, "dozer").unwrap();
            assert_eq!(removed.trim_end(), original.trim_end(), "{original:?}");
        }
    }

    #[test]
    fn products_do_not_touch_each_others_blocks() {
        let both = upsert_todo(&upsert_todo("x\n", "dozer").unwrap(), "digger").unwrap();
        let without_dozer = remove_todo(&both, "dozer").unwrap();
        assert!(without_dozer.contains("digger:todo-guidance:begin"));
        assert!(!without_dozer.contains("dozer:todo-guidance"));
    }

    #[test]
    fn two_blocks_install_and_remove_independently() {
        let todo = |t: &str| upsert(t, "dozer", "todo-guidance", "todo\n").unwrap();
        let memory = |t: &str| upsert(t, "dozer", "memory-guidance", "memory\n").unwrap();
        let drop_todo = |t: &str| remove(t, "dozer", "todo-guidance").unwrap();
        let drop_memory = |t: &str| remove(t, "dozer", "memory-guidance").unwrap();
        for original in ["", "# mine\nkeep me\n"] {
            let both = memory(&todo(original));
            assert_eq!(memory(&todo(&both)), both, "幂等");
            assert_eq!(drop_memory(&both), todo(original));
            assert_eq!(drop_todo(&both), memory(original));
            assert_eq!(drop_todo(&drop_memory(&both)), original);
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("CLAUDE.md");
        std::fs::write(&path, "# mine\n").unwrap();
        assert_eq!(apply(&path, "dozer", true), 0);
        let installed = std::fs::read_to_string(&path).unwrap();
        assert!(installed.contains(crate::instructions::TODO_PLAYBOOK));
        assert!(installed.contains(crate::instructions::MEMORY_PLAYBOOK));
        assert_eq!(apply(&path, "dozer", false), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# mine\n");
    }

    #[test]
    fn unpaired_markers_are_refused() {
        let broken = "<!-- dozer:todo-guidance:begin -->\nno end\n";
        assert!(upsert_todo(broken, "dozer").is_err());
        assert!(remove_todo(broken, "dozer").is_err());
        let reversed = "<!-- dozer:todo-guidance:end -->\n<!-- dozer:todo-guidance:begin -->\n";
        assert!(upsert_todo(reversed, "dozer").is_err());
    }

    #[test]
    fn apply_creates_then_removes_a_file_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("CLAUDE.md");
        assert_eq!(apply(&path, "dozer", true), 0);
        assert!(std::fs::read_to_string(&path).unwrap().contains("add_todo"));
        assert_eq!(apply(&path, "dozer", false), 0);
        assert!(!path.exists(), "只剩我们的块时卸载应删掉文件");
        assert_eq!(apply(&path, "dozer", false), 0, "文件不存在时卸载是空操作");
    }

    #[test]
    fn apply_keeps_the_users_own_text_and_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles-CLAUDE.md");
        std::fs::write(&real, "# mine\n@RTK.md\n").unwrap();
        let link = dir.path().join("CLAUDE.md");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(apply(&link, "dozer", true), 0);
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "符号链接必须保留"
        );
        let text = std::fs::read_to_string(&real).unwrap();
        assert!(text.starts_with("# mine\n@RTK.md\n\n"));
        assert_eq!(apply(&link, "dozer", false), 0);
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "# mine\n@RTK.md\n");
    }

    #[test]
    fn apply_refuses_unpaired_markers_without_touching_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        let broken = "<!-- dozer:todo-guidance:begin -->\nhand edited\n";
        std::fs::write(&path, broken).unwrap();
        assert_eq!(apply(&path, "dozer", true), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn only_agents_with_a_known_rules_file_get_one() {
        assert!(rules_path_for("claude", "DOZER").is_some());
        assert!(rules_path_for("codex", "DOZER").is_some());
        assert!(rules_path_for("opencode", "DOZER").is_some());
        assert!(rules_path_for("codebuddy", "DOZER").is_none());
        assert!(rules_path_for("qodercn", "DOZER").is_none());
    }
}
