//! 项目规则文件(`docs/dozer-rules.md`)及其在 `CLAUDE.md`/`AGENTS.md` 里的引用。
//!
//! 这些是用户仓库里的文件,规则文件里还会有别人经 git 带来的规则,所以:
//! 只动 Dozer 自己标记之间的内容,标记不成对或 uuid 重复时拒绝一切写入;目标
//! 规范化后必须仍在项目根内(仓库可能带着指向外部的符号链接);先算改动
//! (`plan_*`,不落盘)、再提交(`commit`,文件与计划时不同就整体放弃)。
//!
//! 本模块不加锁:并发的规则操作由调用方(`memory_rules`)串行。

use dozer_core::managed_block;
use dozer_core::protocol::RuleFileChange;
use dozer_file_io::{
    AtomicWriteError, AtomicWriteOutcome, FileError, ProjectRoot, Revision, WriteOptions,
    write_atomic,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

dozer_core::scope!(LOG, module, "project_rules");

pub const RULES_PATH: &str = "docs/dozer-rules.md";
const CLAUDE_PATH: &str = "CLAUDE.md";
const AGENTS_PATH: &str = "AGENTS.md";

const NEW_FILE_HEADING: &str = "# 项目规则\n";
const REFS_BEGIN: &str = "<!-- dozer:rules:begin -->";
const REFS_END: &str = "<!-- dozer:rules:end -->";
const CLAUDE_REF: &str = "@docs/dozer-rules.md\n";
const AGENTS_IMPORT: &str = "@AGENTS.md\n";
const AGENTS_REF: &str = "开工前必须阅读 `docs/dozer-rules.md`(本项目的规则,由 Dozer 维护)。\n";

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_TITLE_CHARS: usize = 256;
/// 标题和正文里不许出现的内容:会被当成(或混淆)Dozer 的标记。
const MARKER_PREFIX: &str = "<!-- dozer:";

/// 规则文件里的一条规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub uuid: String,
    /// 被手工改掉标题行时为空。
    pub title: String,
    pub body: String,
    /// 标记之间内容的 sha256(换行归一化为 LF 后计算)。
    pub hash: String,
}

// ---- 文本 ----

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Begin,
    End,
}

/// 一段受管内容的字节位置。
struct Span {
    id: String,
    /// 开始标记行的行首。
    start: usize,
    inner: std::ops::Range<usize>,
    /// 结束标记之后、它的换行之前。
    marker_end: usize,
    /// 结束标记行的换行之后。
    stop: usize,
}

/// 按整行找标记;正文里顺带提到标记的文字不算。不成对、嵌套、id 重复都是 `Err`。
fn find_spans(
    text: &str,
    classify: impl Fn(&str) -> Result<Option<(Edge, &str)>, String>,
) -> Result<Vec<Span>, String> {
    let unpaired = || "Dozer 标记不成对,拒绝改写".to_string();
    let mut spans: Vec<Span> = Vec::new();
    let mut open: Option<(&str, usize, usize)> = None;
    let mut seen = HashSet::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        // 编辑器/格式化工具可能在标记后留下空白;不容忍的话会当成没有标记而重复追加。
        match (classify(content.trim_end_matches([' ', '\t']))?, open) {
            (None, _) => {}
            (Some((Edge::Begin, id)), None) => {
                if !seen.insert(id) {
                    return Err(format!("Dozer 标记重复({id}),拒绝改写"));
                }
                open = Some((id, start, offset));
            }
            (Some((Edge::End, id)), Some((begun, begin, inner))) if id == begun => {
                spans.push(Span {
                    id: id.to_string(),
                    start: begin,
                    inner: inner..start,
                    marker_end: start + content.len(),
                    stop: offset,
                });
                open = None;
            }
            _ => return Err(unpaired()),
        }
    }
    if open.is_some() {
        return Err(unpaired());
    }
    Ok(spans)
}

fn rule_marker(line: &str) -> Result<Option<(Edge, &str)>, String> {
    let Some(rest) = line.strip_prefix("<!-- dozer:rule:") else {
        return Ok(None);
    };
    let (edge, id) = if let Some(id) = rest.strip_suffix(":begin -->") {
        (Edge::Begin, id)
    } else if let Some(id) = rest.strip_suffix(":end -->") {
        (Edge::End, id)
    } else {
        return Ok(None);
    };
    if id.contains("-->") {
        return Ok(None); // 一行里提到了好几个标记,是说明文字
    }
    if !valid_uuid(id) {
        return Err("规则标记里的 id 不合法,拒绝改写".into());
    }
    Ok(Some((edge, id)))
}

fn reference_marker(line: &str) -> Result<Option<(Edge, &str)>, String> {
    Ok(match line {
        REFS_BEGIN => Some((Edge::Begin, "rules")),
        REFS_END => Some((Edge::End, "rules")),
        _ => None,
    })
}

fn valid_uuid(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn validate(uuid: &str, title: &str, body: &str) -> Result<(), String> {
    if !valid_uuid(uuid) {
        return Err("规则 id 不合法".into());
    }
    if title.trim().is_empty() {
        return Err("规则标题不能为空".into());
    }
    if title.chars().any(char::is_control) {
        return Err("规则标题必须是单行文字".into());
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(format!("规则标题不能超过 {MAX_TITLE_CHARS} 个字符"));
    }
    if body.trim().is_empty() {
        return Err("规则正文不能为空".into());
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(format!("规则正文不能超过 {} KiB", MAX_BODY_BYTES / 1024));
    }
    if title.contains(MARKER_PREFIX) || body.contains(MARKER_PREFIX) {
        return Err(format!("规则里不能出现 `{MARKER_PREFIX}`"));
    }
    Ok(())
}

fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 去掉首尾的空白行和末尾换行;首行缩进与末行行尾空格保留。
fn trim_blank_lines(mut text: &str) -> &str {
    while let Some((line, rest)) = text.split_once('\n')
        && line.trim().is_empty()
    {
        text = rest;
    }
    while let Some((rest, line)) = text.rsplit_once('\n')
        && line.trim().is_empty()
    {
        text = rest;
    }
    if text.trim().is_empty() { "" } else { text }
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 规则文件里的全部小节。标记不成对或 uuid 重复时 `Err`。
pub fn parse(text: &str) -> Result<Vec<Section>, String> {
    Ok(find_spans(text, rule_marker)?
        .into_iter()
        .map(|span| {
            let inner = to_lf(&text[span.inner]);
            // 格式化工具会在标记旁加空行,不能因此认不出标题。
            let content = trim_blank_lines(&inner);
            let (title, body) = match content.strip_prefix("## ") {
                Some(rest) => rest.split_once('\n').unwrap_or((rest, "")),
                None => ("", content),
            };
            Section {
                uuid: span.id,
                title: title.to_string(),
                body: trim_blank_lines(body).to_string(),
                hash: sha256(&inner),
            }
        })
        .collect())
}

/// 一条规则在文件里的完整文本(含标记,以换行结尾)。
pub fn render_section(uuid: &str, title: &str, body: &str) -> String {
    let (begin, end) = section_markers(uuid);
    managed_block::block(&begin, &end, &section_inner(title, body))
}

fn section_markers(uuid: &str) -> (String, String) {
    (
        format!("<!-- dozer:rule:{uuid}:begin -->"),
        format!("<!-- dozer:rule:{uuid}:end -->"),
    )
}

fn section_inner(title: &str, body: &str) -> String {
    format!("## {title}\n\n{}\n", to_lf(body))
}

/// 把 `begin`/`end` 之间写成 `inner`:已有(`span`)则原地替换,没有则追加到末尾;
/// 标记之间的内容(不计换行符差异)一致时原样返回。
fn put_block(text: &str, span: Option<&Span>, begin: &str, end: &str, inner: &str) -> String {
    let block = managed_block::block(begin, end, inner);
    let Some(span) = span else {
        // `append` 只认 LF 的空行。
        return if text.ends_with("\r\n\r\n") {
            format!("{text}{block}")
        } else {
            managed_block::append(text, &block)
        };
    };
    if to_lf(&text[span.inner.clone()]) == inner {
        return text.to_string();
    }
    let block = block.strip_suffix('\n').unwrap_or(&block);
    format!("{}{block}{}", &text[..span.start], &text[span.marker_end..])
}

/// 删掉一段,连同追加时加在它前面的那个空行。前面有两个以上空行时是用户自己的
/// (追加最多凑成一个),不动;也不会让前后两段文字粘到一起。
fn cut_block(text: &str, span: &Span) -> String {
    // 我们加的空行总是 LF,`\r\n` 的空行一定不是我们的。
    fn without_blank_line(head: &str) -> Option<&str> {
        head.strip_suffix('\n').filter(|h| h.ends_with('\n'))
    }
    let (mut head, tail) = (&text[..span.start], &text[span.stop..]);
    if let Some(shorter) = without_blank_line(head)
        && without_blank_line(shorter).is_none()
        && (tail.is_empty() || tail.starts_with('\n') || tail.starts_with("\r\n"))
    {
        head = shorter;
    }
    format!("{head}{tail}")
}

// ---- 路径与读取 ----

/// 规范化后的目标:相对项目根,沿途不再有符号链接。
#[derive(Clone, PartialEq, Eq, Hash)]
struct Target(PathBuf);

impl Target {
    fn as_str(&self) -> Result<&str, String> {
        self.0.to_str().ok_or_else(|| "路径不是 UTF-8".into())
    }
}

struct Loaded {
    text: String,
    revision: Revision,
    hard_linked: bool,
}

fn open_root(root: &Path) -> Result<ProjectRoot, String> {
    ProjectRoot::open(root).map_err(|e| format!("打不开项目目录: {e}"))
}

/// 跟随符号链接找到真正要读写的位置;在项目外、悬空、落进 `.git` 都拒绝。
fn resolve(root: &ProjectRoot, rel: &str) -> Result<Target, String> {
    let base = root.canonical_path();
    let full = base.join(rel);
    let real = |path: &Path| {
        path.canonicalize()
            .map_err(|e| format!("{rel}: 无法解析路径(可能是悬空的符号链接): {e}"))
    };
    // 用 symlink_metadata 判断"存在",悬空链接才不会被当成"还没有这个文件"。
    let present = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{rel}: {e}")),
    };
    let resolved = if present(&full)? {
        real(&full)?
    } else {
        match (full.parent(), full.file_name()) {
            (Some(parent), Some(name)) if present(parent)? => real(parent)?.join(name),
            _ => full, // 父目录(docs/)也还没有
        }
    };
    let inside = resolved
        .strip_prefix(base)
        .map_err(|_| format!("{rel} 指向项目目录之外,拒绝读写"))?;
    if inside
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Err(format!("{rel} 指向 .git 目录,拒绝读写"));
    }
    Ok(Target(inside.to_path_buf()))
}

fn load(root: &ProjectRoot, rel: &str, target: &Target) -> Result<Option<Loaded>, String> {
    let opened = match root.open_file(target.as_str()?) {
        Ok(opened) => opened,
        Err(FileError::NotFound) => return Ok(None),
        Err(e) => return Err(format!("读 {rel} 失败: {e}")),
    };
    let revision = Revision::of(&opened.metadata);
    let hard_linked = opened.metadata.nlink > 1;
    let bytes = opened.read_limited(MAX_FILE_BYTES).map_err(|e| match e {
        FileError::Limit(_) => too_big(rel),
        e => format!("读 {rel} 失败: {e}"),
    })?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{rel} 不是 UTF-8 文本"))?;
    Ok(Some(Loaded {
        text,
        revision,
        hard_linked,
    }))
}

fn too_big(rel: &str) -> String {
    format!("{rel} 超过 {} KiB 上限", MAX_FILE_BYTES / 1024)
}

/// 规则文件里的全部小节;文件不存在 = 空。
pub fn read_sections(root: &Path) -> Result<Vec<Section>, String> {
    let root = open_root(root)?;
    let target = resolve(&root, RULES_PATH)?;
    match load(&root, RULES_PATH, &target)? {
        Some(file) => parse(&file.text).map_err(|e| format!("{RULES_PATH}: {e}")),
        None => Ok(Vec::new()),
    }
}

// ---- 计划 ----

/// 计划阶段读到的一个文件。
struct Planned {
    path: &'static str,
    /// `None` = 文件不存在。
    text: Option<String>,
    spans: Vec<Span>,
}

impl Planned {
    fn text(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    /// 除 Dozer 的块之外还有没有内容。
    fn has_own_content(&self) -> bool {
        let text = self.text();
        let (head, tail) = match self.spans.first() {
            Some(span) => (&text[..span.start], &text[span.stop..]),
            None => (text, ""),
        };
        !head.trim().is_empty() || !tail.trim().is_empty()
    }

    /// 改成 `updated` 所需的改动;内容没变则没有。
    fn change_to(&self, updated: String) -> Result<Option<RuleFileChange>, String> {
        if self.text.as_deref() == Some(updated.as_str()) {
            return Ok(None);
        }
        if updated.len() > MAX_FILE_BYTES {
            return Err(too_big(self.path));
        }
        Ok(Some(RuleFileChange {
            path: self.path.to_string(),
            create: self.text.is_none(),
            text: updated,
            base_hash: self.text.as_deref().map(sha256),
            previous_text: self.text.clone(),
        }))
    }
}

fn plan_read(root: &ProjectRoot, path: &'static str, target: &Target) -> Result<Planned, String> {
    let text = load(root, path, target)?.map(|f| f.text);
    let body = text.as_deref().unwrap_or_default();
    let spans = if path == RULES_PATH {
        find_spans(body, rule_marker)
    } else {
        find_spans(body, reference_marker)
    }
    .map_err(|e| format!("{path}: {e}"))?;
    Ok(Planned { path, text, spans })
}

fn same_as_rules_file() -> String {
    format!("{CLAUDE_PATH} 或 {AGENTS_PATH} 与 {RULES_PATH} 是同一个文件,拒绝写入")
}

/// 读并检查三个文件(任何一个有问题就不允许写)。返回规则文件,以及各引用文件和
/// 它该有的引用内容;`CLAUDE.md` 与 `AGENTS.md` 是同一个文件时只有一项,含两行。
fn survey(root: &Path) -> Result<(Planned, Vec<(Planned, String)>), String> {
    let root = open_root(root)?;
    let read = |path, target: &Target| plan_read(&root, path, target);
    let rules = resolve(&root, RULES_PATH)?;
    let claude = resolve(&root, CLAUDE_PATH)?;
    let agents = resolve(&root, AGENTS_PATH)?;
    if rules == claude || rules == agents {
        return Err(same_as_rules_file());
    }
    let references = if claude == agents {
        vec![(
            read(CLAUDE_PATH, &claude)?,
            format!("{CLAUDE_REF}{AGENTS_REF}"),
        )]
    } else {
        let claude = read(CLAUDE_PATH, &claude)?;
        let agents = read(AGENTS_PATH, &agents)?;
        // 没有 CLAUDE.md 时 Claude 会读 AGENTS.md;我们一建 CLAUDE.md 就把它挡住了,
        // 所以用户在 AGENTS.md 里有自己的内容时要引回来。已写下的这一行以后保留。
        let import_agents = match claude.spans.first() {
            Some(span) => claude.text()[span.inner.clone()]
                .lines()
                .any(|line| line.trim() == AGENTS_IMPORT.trim()),
            None => claude.text.is_none() && agents.has_own_content(),
        };
        let import = if import_agents { AGENTS_IMPORT } else { "" };
        vec![
            (claude, format!("{CLAUDE_REF}{import}")),
            (agents, AGENTS_REF.to_string()),
        ]
    };
    Ok((read(RULES_PATH, &rules)?, references))
}

/// 规则文件里写入或更新一条规则所需的改动。
fn upsert_section(
    rules: &Planned,
    uuid: &str,
    title: &str,
    body: &str,
) -> Result<Option<RuleFileChange>, String> {
    let (begin, end) = section_markers(uuid);
    let section = section_inner(title, body);
    let span = rules.spans.iter().find(|s| s.id == uuid);
    let current = rules.text.as_deref().unwrap_or(NEW_FILE_HEADING);
    rules.change_to(put_block(current, span, &begin, &end, &section))
}

/// 写入或更新一条规则所需的全部改动(含两处引用),只算不写。已经一致的文件不在其中。
/// 会动到用户的 `CLAUDE.md`/`AGENTS.md`,只用于有预览的提升。
pub fn plan_upsert(
    root: &Path,
    uuid: &str,
    title: &str,
    body: &str,
) -> Result<Vec<RuleFileChange>, String> {
    validate(uuid, title, body)?;
    let (rules, references) = survey(root)?;
    let mut changes = Vec::new();
    changes.extend(upsert_section(&rules, uuid, title, body)?);
    for (file, inner) in references {
        let span = file.spans.first();
        let updated = put_block(file.text(), span, REFS_BEGIN, REFS_END, &inner);
        changes.extend(file.change_to(updated)?);
    }
    Ok(changes)
}

/// 同 `plan_upsert`,但只动规则文件:没有预览的改写不能碰引用文件。它们有坏标记、
/// 读不了或指向项目外都不影响;只有它们就是规则文件本身时才拒绝,否则会一起改掉。
pub fn plan_section(
    root: &Path,
    uuid: &str,
    title: &str,
    body: &str,
) -> Result<Vec<RuleFileChange>, String> {
    validate(uuid, title, body)?;
    let root = open_root(root)?;
    let target = resolve(&root, RULES_PATH)?;
    if [CLAUDE_PATH, AGENTS_PATH]
        .iter()
        .any(|rel| resolve(&root, rel).is_ok_and(|t| t == target))
    {
        return Err(same_as_rules_file());
    }
    let rules = plan_read(&root, RULES_PATH, &target)?;
    let change = upsert_section(&rules, uuid, title, body)?;
    Ok(change.into_iter().collect())
}

/// 这个引用文件能不能让 agent 读到规则。用户自己写的引用也算数;`CLAUDE.md`
/// 靠 `@` 导入,所以反引号里或注明用的文字不算。
fn references_rules(path: &str, text: &str, needs_agents: bool) -> bool {
    let imports = text
        .split_whitespace()
        .any(|word| word == CLAUDE_REF.trim() || word == "@./docs/dozer-rules.md");
    let mentions = text.contains(RULES_PATH);
    match path {
        // 两个名字指向同一个文件时两种读法都要满足。
        CLAUDE_PATH => imports && (!needs_agents || text.contains(AGENTS_REF.trim())),
        _ => mentions,
    }
}

/// 规则文件里有规则、而某个引用文件读不到它时,补回引用所需的改动;只算不写,
/// 同样会动 `CLAUDE.md`/`AGENTS.md`,只用于有预览的补回。没有规则或不缺则为空。
pub fn plan_references(root: &Path) -> Result<Vec<RuleFileChange>, String> {
    // 没有规则时引用文件坏成什么样都无关。
    if read_sections(root)?.is_empty() {
        return Ok(Vec::new());
    }
    let (_, references) = survey(root)?;
    // 只有一项 = `CLAUDE.md` 与 `AGENTS.md` 是同一个文件。
    let shared = references.len() == 1;
    let mut changes = Vec::new();
    for (file, inner) in references {
        if references_rules(file.path, file.text(), shared) {
            continue;
        }
        let span = file.spans.first();
        let updated = put_block(file.text(), span, REFS_BEGIN, REFS_END, &inner);
        changes.extend(file.change_to(updated)?);
    }
    Ok(changes)
}

/// 删掉一条规则所需的改动,只算不写。引用与(可能变空的)规则文件保留;没有这条则为空。
pub fn plan_remove(root: &Path, uuid: &str) -> Result<Vec<RuleFileChange>, String> {
    let (rules, _) = survey(root)?;
    let Some(span) = rules.spans.iter().find(|s| s.id == uuid) else {
        return Ok(Vec::new());
    };
    let change = rules.change_to(cut_block(rules.text(), span))?;
    Ok(change.into_iter().collect())
}

// ---- 提交 ----

/// 落盘。先核对全部文件:路径仍在项目内、内容仍是算计划时的样子,任一不符就一个
/// 都不写。每个文件原子替换,但多个文件之间不是事务:中途出错时先写的会留下。
/// 因此规则文件最后写——失败只可能留下无害且可重复写入的引用,不会留下没人认领的规则。
pub fn commit(root: &Path, changes: &[RuleFileChange]) -> Result<(), String> {
    let root = open_root(root)?;
    let mut seen = HashSet::new();
    let mut ready = Vec::new();
    for change in changes {
        let rel = change.path.as_str();
        if ![RULES_PATH, CLAUDE_PATH, AGENTS_PATH].contains(&rel) {
            return Err(format!("{rel} 不是规则相关的文件,拒绝写入"));
        }
        let target = resolve(&root, rel)?;
        if !seen.insert(target.clone()) {
            return Err(format!("{rel} 在同一次改动里出现了两次,拒绝写入"));
        }
        let current = load(&root, rel, &target)?;
        if current.as_ref().map(|f| sha256(&f.text)) != change.base_hash {
            return Err(changed(rel));
        }
        if current.as_ref().is_some_and(|f| f.hard_linked) {
            return Err(format!("{rel} 有多个硬链接,拒绝写入"));
        }
        if change.text.len() > MAX_FILE_BYTES {
            return Err(too_big(rel));
        }
        ready.push((change, target, current.map(|f| f.revision)));
    }
    ready.sort_by_key(|(change, ..)| change.path == RULES_PATH);
    for (change, target, revision) in ready {
        let rel = change.path.as_str();
        match revision {
            Some(revision) => replace(&root, rel, &target, revision, &change.text)?,
            None => create(&root, rel, &target, &change.text)?,
        }
    }
    Ok(())
}

fn changed(rel: &str) -> String {
    format!("{rel} 在此期间被改动过,请重新加载后再试")
}

fn replace(
    root: &ProjectRoot,
    rel: &str,
    target: &Target,
    revision: Revision,
    text: &str,
) -> Result<(), String> {
    let options = WriteOptions {
        expected_revision: Some(revision),
        create: false,
        ..WriteOptions::default()
    };
    match write_atomic(root, target.as_str()?, text.as_bytes(), &options) {
        Ok(AtomicWriteOutcome::Committed { .. }) => Ok(()),
        // 内容已经换上去了,只是目录没能同步:按成功处理,否则调用方会以为没写。
        Ok(AtomicWriteOutcome::CommittedDurabilityUnknown { warning, .. })
        | Err(AtomicWriteError::CommittedDurabilityUnknown { warning, .. }) => {
            dozer_core::log_warn!(LOG, file = rel, %warning, "规则文件已写入,但未确认落盘");
            Ok(())
        }
        Err(AtomicWriteError::NotCommitted(FileError::Conflict | FileError::NotFound)) => {
            Err(changed(rel))
        }
        Err(AtomicWriteError::NotCommitted(e)) => Err(format!("写 {rel} 失败: {e}")),
    }
}

/// 新建文件:同目录临时文件写好后改名,目标若已出现则失败而不是覆盖。
/// 不用 `write_atomic`:它建出的文件是 0600,且会覆盖刚出现的同名文件。
fn create(root: &ProjectRoot, rel: &str, target: &Target, text: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let failed = |e: std::io::Error| format!("写 {rel} 失败: {e}");
    let full = root.canonical_path().join(&target.0);
    let parent = full.parent().ok_or("路径没有上级目录")?;
    if let Err(e) = std::fs::create_dir(parent)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(failed(e));
    }
    if resolve(root, rel)? != *target {
        return Err(changed(rel));
    }
    let mut file = tempfile::Builder::new()
        .prefix(".dozer-tmp-")
        .permissions(std::fs::Permissions::from_mode(0o666)) // 再经 umask,与普通新文件一致
        .tempfile_in(parent)
        .map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    file.persist_noclobber(&full)
        .map_err(|e| match e.error.kind() {
            ErrorKind::AlreadyExists => changed(rel),
            _ => failed(e.error),
        })?;
    if let Err(error) = std::fs::File::open(parent).and_then(|dir| dir.sync_all()) {
        dozer_core::log_warn!(LOG, file = rel, %error, "规则文件已写入,但未确认落盘");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const TARGETS: [&str; 3] = [RULES_PATH, "CLAUDE.md", "AGENTS.md"];
    const FOREIGN: &str = "<!-- dozer:rule:9f-foreign:begin -->\r\n## 同事的\r\n\r\n正文\r\n<!-- dozer:rule:9f-foreign:end -->\r\n";

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("docs")).unwrap();
        dir
    }

    fn put(root: &Path, rel: &str, text: &str) {
        fs::write(root.join(rel), text).unwrap();
    }

    fn get(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel)).unwrap()
    }

    fn promote(root: &Path, uuid: &str, title: &str, body: &str) -> Result<(), String> {
        commit(root, &plan_upsert(root, uuid, title, body)?)
    }

    fn paths(changes: &[RuleFileChange]) -> Vec<&str> {
        changes.iter().map(|c| c.path.as_str()).collect()
    }

    /// 目录下全部条目及内容,用来断言"一个字节都没动"。
    fn snapshot(root: &Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    stack.push(entry.path());
                }
                out.push((entry.path(), fs::read(entry.path()).ok()));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn upsert_creates_file_and_both_references_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap(); // 连 docs/ 都没有
        let root = dir.path();
        let changes = plan_upsert(root, "u1", "标题", "第一行\n\n第二行").unwrap();
        assert_eq!(paths(&changes), TARGETS);
        assert!(changes.iter().all(|c| c.create && c.base_hash.is_none()));
        assert_eq!(fs::read_dir(root).unwrap().count(), 0, "计划阶段不落盘");
        commit(root, &changes).unwrap();
        assert_eq!(
            get(root, RULES_PATH),
            "# 项目规则\n\n<!-- dozer:rule:u1:begin -->\n## 标题\n\n第一行\n\n第二行\n<!-- dozer:rule:u1:end -->\n"
        );
        assert_eq!(
            get(root, "CLAUDE.md"),
            "<!-- dozer:rules:begin -->\n@docs/dozer-rules.md\n<!-- dozer:rules:end -->\n"
        );
        assert_eq!(
            get(root, "AGENTS.md"),
            "<!-- dozer:rules:begin -->\n开工前必须阅读 `docs/dozer-rules.md`(本项目的规则,由 Dozer 维护)。\n<!-- dozer:rules:end -->\n"
        );
        assert_eq!(fs::read_dir(root).unwrap().count(), 3, "不留临时文件");
        assert!(
            plan_upsert(root, "u1", "标题", "第一行\n\n第二行")
                .unwrap()
                .is_empty()
        );

        let sections = read_sections(root).unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(
            (sections[0].uuid.as_str(), sections[0].title.as_str()),
            ("u1", "标题")
        );
        assert_eq!(sections[0].body, "第一行\n\n第二行");

        let changes = plan_upsert(root, "u1", "标题", "新").unwrap();
        assert_eq!(paths(&changes), [RULES_PATH]);
        assert!(!changes[0].create);
        commit(root, &changes).unwrap();
        assert_eq!(read_sections(root).unwrap()[0].body, "新");
    }

    #[test]
    fn missing_file_has_no_sections_and_removing_nothing_plans_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_sections(dir.path()).unwrap().is_empty());
        assert!(plan_remove(dir.path(), "u1").unwrap().is_empty());
    }

    #[test]
    fn other_sections_and_user_text_survive_byte_for_byte() {
        for user in [
            format!("# 手写\r\n\r\n说明\r\n\r\n{FOREIGN}尾巴没有换行"),
            format!("{FOREIGN}\r\n"),
            "没有换行".to_string(),
            "空白结尾  \n\n\n".to_string(),
        ] {
            let dir = project();
            let root = dir.path();
            put(root, RULES_PATH, &user);
            put(root, "CLAUDE.md", "# mine\r\n尾巴");
            promote(root, "u1", "一", "a").unwrap();
            promote(root, "u2", "二", "b").unwrap();
            let both = get(root, RULES_PATH);
            assert!(both.starts_with(&user), "{user:?}");
            assert!(get(root, "CLAUDE.md").starts_with("# mine\r\n尾巴\n\n<!-- dozer:rules"));

            promote(root, "u1", "一", "改过").unwrap();
            assert_eq!(get(root, RULES_PATH), both.replace("\na\n", "\n改过\n"));

            commit(root, &plan_remove(root, "u1").unwrap()).unwrap();
            let rest = get(root, RULES_PATH);
            assert!(rest.starts_with(&user), "{user:?} -> {rest:?}");
            assert!(rest.ends_with(&render_section("u2", "二", "b")));
            commit(root, &plan_remove(root, "u2").unwrap()).unwrap();
            assert_eq!(get(root, RULES_PATH).trim_end(), user.trim_end());
            assert!(
                get(root, "CLAUDE.md").contains("@docs/dozer-rules.md"),
                "引用保留"
            );
        }
    }

    #[test]
    fn removing_a_section_does_not_join_the_paragraphs_around_it() {
        let dir = project();
        let root = dir.path();
        put(
            root,
            RULES_PATH,
            &format!("前\n\n{}后\n", render_section("u1", "t", "b")),
        );
        commit(root, &plan_remove(root, "u1").unwrap()).unwrap();
        assert_eq!(get(root, RULES_PATH), "前\n\n后\n");
    }

    #[test]
    fn hash_ignores_line_endings_but_not_edits() {
        let lf = render_section("u1", "t", "a\nb");
        let hash = |text: &str| parse(text).unwrap()[0].hash.clone();
        assert_eq!(hash(&lf), hash(&lf.replace('\n', "\r\n")));
        assert_ne!(hash(&lf), hash(&lf.replace("a\n", "a \n")));
        // 换行被 git 换成 CRLF 的同一小节不算改动。
        let dir = project();
        promote(dir.path(), "u1", "t", "a\nb").unwrap();
        for rel in TARGETS {
            put(dir.path(), rel, &get(dir.path(), rel).replace('\n', "\r\n"));
        }
        assert!(
            plan_upsert(dir.path(), "u1", "t", "a\nb")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unpaired_or_duplicate_markers_refuse_every_write() {
        let good = render_section("u1", "t", "b");
        let begin = "<!-- dozer:rule:u1:begin -->\n";
        let end = "<!-- dozer:rule:u1:end -->\n";
        for broken in [
            begin.to_string(),
            end.to_string(),
            format!("{end}{begin}"),
            format!("{good}{good}"),
            format!("{begin}{}{end}", render_section("u2", "t", "b")),
            format!("{begin}x\n<!-- dozer:rule:u2:end -->\n"),
            "<!-- dozer:rule:坏 id:begin -->\nx\n<!-- dozer:rule:坏 id:end -->\n".to_string(),
        ] {
            let dir = project();
            put(dir.path(), RULES_PATH, &broken);
            let before = snapshot(dir.path());
            assert!(parse(&broken).is_err(), "{broken}");
            assert!(read_sections(dir.path()).is_err());
            for uuid in ["u1", "u2", "other"] {
                assert!(plan_upsert(dir.path(), uuid, "t", "b").is_err());
                assert!(plan_section(dir.path(), uuid, "t", "b").is_err());
                assert!(plan_remove(dir.path(), uuid).is_err());
            }
            assert_eq!(snapshot(dir.path()), before);
        }
        let (rb, re) = ("<!-- dozer:rules:begin -->\n", "<!-- dozer:rules:end -->\n");
        for rel in ["CLAUDE.md", "AGENTS.md"] {
            for broken in [
                rb.to_string(),
                re.to_string(),
                format!("{re}{rb}"),
                format!("{rb}{re}{rb}{re}"),
            ] {
                let dir = project();
                put(dir.path(), RULES_PATH, &good);
                put(dir.path(), rel, &broken);
                assert!(plan_upsert(dir.path(), "u2", "t", "b").is_err());
                assert!(plan_remove(dir.path(), "u1").is_err());
            }
        }
    }

    #[test]
    fn text_that_only_mentions_a_marker_is_not_a_marker() {
        let dir = project();
        let root = dir.path();
        let rules = "用 `<!-- dozer:rule:u1:begin -->` 标记\n  <!-- dozer:rule:u1:end --> 收尾\n";
        let claude = "见 <!-- dozer:rules:end --> 与 <!-- dozer:rules:begin -->\n";
        put(root, RULES_PATH, rules);
        put(root, "CLAUDE.md", claude);
        promote(root, "u1", "t", "b").unwrap();
        assert!(get(root, RULES_PATH).starts_with(rules));
        assert!(get(root, "CLAUDE.md").starts_with(claude));
        assert_eq!(read_sections(root).unwrap().len(), 1);
        assert!(plan_upsert(root, "u1", "t", "b").unwrap().is_empty());
    }

    #[test]
    fn symlink_leaving_the_project_is_refused_and_target_untouched() {
        for rel in TARGETS {
            for dangling in [false, true] {
                let outside = tempfile::tempdir().unwrap();
                let victim = outside.path().join("victim.md");
                if !dangling {
                    fs::write(&victim, "外部\n").unwrap();
                }
                let dir = project();
                symlink(&victim, dir.path().join(rel)).unwrap();
                let before = (snapshot(dir.path()), snapshot(outside.path()));
                assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err(), "{rel}");
                assert!(plan_remove(dir.path(), "u1").is_err(), "{rel}");
                // 只动规则文件的改写不受引用文件影响。
                let section = plan_section(dir.path(), "u1", "t", "b");
                assert_eq!(section.is_err(), rel == RULES_PATH, "{rel}");
                // 绕过计划直接提交也一样。
                let forged = RuleFileChange {
                    path: rel.into(),
                    create: dangling,
                    text: "x".into(),
                    base_hash: (!dangling).then(|| sha256("外部\n")),
                    previous_text: None,
                };
                assert!(commit(dir.path(), &[forged]).is_err(), "{rel}");
                assert_eq!((snapshot(dir.path()), snapshot(outside.path())), before);
            }
        }
    }

    #[test]
    fn symlinked_docs_directory_is_refused_outside_and_followed_inside() {
        for dangling in [false, true] {
            let outside = tempfile::tempdir().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let to = if dangling {
                outside.path().join("nope")
            } else {
                outside.path().into()
            };
            symlink(to, dir.path().join("docs")).unwrap();
            assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err());
            assert!(read_sections(dir.path()).is_err());
            assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        }
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("documentation")).unwrap();
        symlink("documentation", dir.path().join("docs")).unwrap();
        promote(dir.path(), "u1", "t", "b").unwrap();
        assert!(dir.path().join("documentation/dozer-rules.md").is_file());
    }

    #[test]
    fn links_into_the_git_directory_are_refused() {
        let dir = project();
        fs::create_dir(dir.path().join(".git")).unwrap();
        put(dir.path(), ".git/config", "[core]\n");
        symlink(".git/config", dir.path().join("CLAUDE.md")).unwrap();
        assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err());
        assert_eq!(get(dir.path(), ".git/config"), "[core]\n");
    }

    #[test]
    fn claude_and_agents_as_one_file_get_one_block() {
        for (link, real) in [("AGENTS.md", "CLAUDE.md"), ("CLAUDE.md", "AGENTS.md")] {
            let dir = project();
            let root = dir.path();
            put(root, real, "# mine\n");
            fs::set_permissions(root.join(real), fs::Permissions::from_mode(0o640)).unwrap();
            symlink(real, root.join(link)).unwrap();
            let changes = plan_upsert(root, "u1", "t", "b").unwrap();
            assert_eq!(paths(&changes), [RULES_PATH, "CLAUDE.md"]);
            commit(root, &changes).unwrap();
            assert_eq!(
                get(root, real),
                "# mine\n\n<!-- dozer:rules:begin -->\n@docs/dozer-rules.md\n开工前必须阅读 `docs/dozer-rules.md`(本项目的规则,由 Dozer 维护)。\n<!-- dozer:rules:end -->\n"
            );
            assert!(fs::symlink_metadata(root.join(link)).unwrap().is_symlink());
            assert_eq!(
                fs::metadata(root.join(real)).unwrap().permissions().mode() & 0o777,
                0o640
            );
            assert!(plan_upsert(root, "u1", "t", "b").unwrap().is_empty());
        }
    }

    #[test]
    fn a_reference_file_that_is_the_rules_file_is_refused() {
        let dir = project();
        put(dir.path(), RULES_PATH, "x\n");
        symlink(RULES_PATH, dir.path().join("CLAUDE.md")).unwrap();
        assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err());
        assert!(plan_section(dir.path(), "u1", "t", "b").is_err());
    }

    #[test]
    fn commit_aborts_when_a_file_changed_since_planning() {
        for rel in TARGETS {
            // 计划时存在,之后被改 / 被删;计划时不存在,之后出现。
            for (existed, later) in [
                (true, Some("改了\n")),
                (true, None),
                (false, Some("新来的\n")),
            ] {
                let dir = project();
                let root = dir.path();
                if existed {
                    put(root, rel, "原文\n");
                }
                let changes = plan_upsert(root, "u1", "t", "b").unwrap();
                match later {
                    Some(text) => put(root, rel, text),
                    None => fs::remove_file(root.join(rel)).unwrap(),
                }
                let before = snapshot(root);
                assert!(commit(root, &changes).is_err(), "{rel}");
                assert_eq!(snapshot(root), before, "{rel}: 任何文件都不能动");
            }
        }
    }

    #[test]
    fn commit_only_touches_the_three_known_files() {
        let dir = project();
        let change = |path: &str| RuleFileChange {
            path: path.into(),
            create: true,
            text: "x".into(),
            base_hash: None,
            previous_text: None,
        };
        for path in [
            "src/main.rs",
            "../CLAUDE.md",
            "docs/../CLAUDE.md",
            "/tmp/CLAUDE.md",
        ] {
            assert!(commit(dir.path(), &[change(path)]).is_err(), "{path}");
        }
        assert!(commit(dir.path(), &[change("CLAUDE.md"), change("CLAUDE.md")]).is_err());
        assert!(!dir.path().join("CLAUDE.md").exists());
    }

    #[test]
    fn a_hard_linked_file_stops_the_commit_before_anything_is_written() {
        let dir = project();
        put(dir.path(), "AGENTS.md", "x\n");
        fs::hard_link(dir.path().join("AGENTS.md"), dir.path().join("other.md")).unwrap();
        let before = snapshot(dir.path());
        assert!(promote(dir.path(), "u1", "t", "b").is_err());
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn oversize_file_is_refused() {
        for rel in TARGETS {
            let dir = project();
            put(dir.path(), rel, &"x".repeat(MAX_FILE_BYTES + 1));
            assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err(), "{rel}");
            // 正好到上限可以读,但写完会超,也要拒绝——否则下次就读不回来了。
            put(dir.path(), rel, &"x".repeat(MAX_FILE_BYTES));
            assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err(), "{rel}");
        }
    }

    #[test]
    fn non_utf8_file_is_refused() {
        let dir = project();
        fs::write(dir.path().join("CLAUDE.md"), [0xff, 0xfe, b'a']).unwrap();
        assert!(plan_upsert(dir.path(), "u1", "t", "b").is_err());
    }

    #[test]
    fn invalid_title_body_or_uuid_is_refused() {
        let dir = project();
        let plan = |uuid: &str, title: &str, body: &str| plan_upsert(dir.path(), uuid, title, body);
        assert!(plan("new", &"题".repeat(256), &"b".repeat(8 * 1024)).is_ok());
        for (uuid, title, body) in [
            ("u1", "", "b"),
            ("u1", " ", "b"),
            ("u1", "a\nb", "b"),
            ("u1", "a\rb", "b"),
            ("u1", "<!-- dozer:x", "b"),
            ("u1", "t", " \n"),
            ("u1", "t", "x <!-- dozer:rule:u2:end -->"),
            ("", "t", "b"),
            ("a:b", "t", "b"),
            ("a\nb", "t", "b"),
        ] {
            assert!(
                plan(uuid, title, body).is_err(),
                "{uuid:?} {title:?} {body:?}"
            );
        }
        assert!(plan("u1", &"题".repeat(257), "b").is_err());
        assert!(plan("u1", "t", &"b".repeat(8 * 1024 + 1)).is_err());
    }

    #[test]
    fn hand_edited_section_without_a_heading_still_parses() {
        let text = "<!-- dozer:rule:u1:begin -->\n只剩正文\n<!-- dozer:rule:u1:end -->";
        let sections = parse(text).unwrap();
        assert_eq!(
            (sections[0].title.as_str(), sections[0].body.as_str()),
            ("", "只剩正文")
        );
        assert_eq!(
            parse("<!-- dozer:rule:u1:begin -->\n<!-- dozer:rule:u1:end -->\n").unwrap()[0].body,
            ""
        );
    }

    #[test]
    fn blank_lines_a_formatter_adds_do_not_hide_the_title() {
        let raw = "<!-- dozer:rule:u1:begin -->\n\n \n## 标题\n\n\n    缩进\n\n第二段\n\n\n<!-- dozer:rule:u1:end -->\n";
        let section = &parse(raw).unwrap()[0];
        assert_eq!(section.title, "标题");
        assert_eq!(section.body, "    缩进\n\n第二段");
        let tidy = render_section("u1", &section.title, &section.body);
        assert_ne!(
            section.hash,
            parse(&tidy).unwrap()[0].hash,
            "哈希按原始内容算"
        );
    }

    #[test]
    fn blank_lines_the_user_had_survive_promote_and_demote() {
        for user in ["a\r\n\r\n", "a\n\n\n", "a\n\n\n\n", "a\r\n\r\n\r\n", "a\n"] {
            let dir = project();
            let root = dir.path();
            put(root, RULES_PATH, user);
            for _ in 0..2 {
                promote(root, "u1", "t", "b").unwrap();
                commit(root, &plan_remove(root, "u1").unwrap()).unwrap();
                assert_eq!(get(root, RULES_PATH), user);
            }
        }
    }

    #[test]
    fn trailing_spaces_after_a_marker_do_not_hide_it() {
        let dir = project();
        let root = dir.path();
        promote(root, "u1", "t", "b").unwrap();
        for rel in TARGETS {
            put(root, rel, &get(root, rel).replace("-->\n", "--> \t\r\n"));
        }
        assert_eq!(read_sections(root).unwrap().len(), 1);
        assert!(plan_upsert(root, "u1", "t", "b").unwrap().is_empty());
        promote(root, "u1", "t", "新").unwrap();
        assert_eq!(read_sections(root).unwrap().len(), 1);
        assert_eq!(read_sections(root).unwrap()[0].body, "新");
    }

    #[test]
    fn a_new_claude_file_imports_an_existing_agents_file() {
        const BOTH: &str = "<!-- dozer:rules:begin -->\n@docs/dozer-rules.md\n@AGENTS.md\n<!-- dozer:rules:end -->\n";
        let dir = project();
        let root = dir.path();
        put(root, "AGENTS.md", "# 我的约定\n");
        promote(root, "u1", "t", "b").unwrap();
        assert_eq!(get(root, "CLAUDE.md"), BOTH);
        assert!(plan_upsert(root, "u1", "t", "b").unwrap().is_empty());
        promote(root, "u2", "t", "b").unwrap();
        assert_eq!(get(root, "CLAUDE.md"), BOTH);

        // AGENTS.md 里只有 Dozer 的块,或 CLAUDE.md 本来就有:不加这一行。
        fs::remove_file(root.join("CLAUDE.md")).unwrap();
        let block = managed_block::block(REFS_BEGIN, REFS_END, AGENTS_REF);
        put(root, "AGENTS.md", &format!("\n{block}\n"));
        promote(root, "u1", "t", "c").unwrap();
        assert!(!get(root, "CLAUDE.md").contains("@AGENTS.md"));
        put(root, "AGENTS.md", "# 我的约定\n");
        put(root, "CLAUDE.md", "# mine\n");
        promote(root, "u1", "t", "d").unwrap();
        assert!(!get(root, "CLAUDE.md").contains("@AGENTS.md"));
    }

    #[test]
    fn references_are_not_needed_without_any_rule() {
        let dir = project();
        assert_eq!(plan_references(dir.path()).unwrap(), Vec::new());
        put(dir.path(), RULES_PATH, "# 项目规则\n");
        assert_eq!(plan_references(dir.path()).unwrap(), Vec::new());
    }

    #[test]
    fn a_broken_reference_block_is_an_error_only_when_rules_exist() {
        let dir = project();
        let root = dir.path();
        put(root, "CLAUDE.md", &format!("{REFS_BEGIN}\n"));
        assert_eq!(plan_references(root).unwrap(), Vec::new());
        put(root, RULES_PATH, &render_section("u1", "标题", "正文"));
        assert!(plan_references(root).unwrap_err().contains("CLAUDE.md"));
    }

    #[test]
    fn missing_references_are_restored_without_touching_the_rules_file() {
        let dir = project();
        let root = dir.path();
        promote(root, "u1", "标题", "正文").unwrap();
        assert_eq!(plan_references(root).unwrap(), Vec::new(), "刚提升完不缺");
        let rules = get(root, RULES_PATH);
        put(root, "CLAUDE.md", "# 我的说明\n");
        fs::remove_file(root.join("AGENTS.md")).unwrap();

        let changes = plan_references(root).unwrap();
        assert_eq!(paths(&changes), ["CLAUDE.md", "AGENTS.md"]);
        commit(root, &changes).unwrap();
        assert!(get(root, "CLAUDE.md").starts_with("# 我的说明\n"));
        assert!(get(root, "CLAUDE.md").contains(CLAUDE_REF));
        assert!(get(root, "AGENTS.md").contains(AGENTS_REF));
        assert_eq!(get(root, RULES_PATH), rules);
        assert_eq!(plan_references(root).unwrap(), Vec::new());
    }

    #[test]
    fn hand_written_references_count() {
        let dir = project();
        let root = dir.path();
        promote(root, "u1", "标题", "正文").unwrap();
        put(root, "CLAUDE.md", "规则见下\n\n- @./docs/dozer-rules.md\n");
        put(root, "AGENTS.md", "Read docs/dozer-rules.md first.\n");
        assert_eq!(plan_references(root).unwrap(), Vec::new());
    }

    #[test]
    fn a_quoted_mention_in_claude_md_is_not_an_import() {
        let dir = project();
        let root = dir.path();
        promote(root, "u1", "标题", "正文").unwrap();
        put(root, "CLAUDE.md", "不要删 `@docs/dozer-rules.md` 这一行\n");
        assert_eq!(paths(&plan_references(root).unwrap()), ["CLAUDE.md"]);
    }

    #[test]
    fn a_line_removed_from_the_managed_block_is_put_back() {
        let dir = project();
        let root = dir.path();
        promote(root, "u1", "标题", "正文").unwrap();
        put(root, "CLAUDE.md", &format!("{REFS_BEGIN}\n{REFS_END}\n"));
        commit(root, &plan_references(root).unwrap()).unwrap();
        assert_eq!(
            get(root, "CLAUDE.md"),
            format!("{REFS_BEGIN}\n{CLAUDE_REF}{REFS_END}\n")
        );
    }

    #[test]
    fn one_file_serving_both_needs_both_references() {
        let dir = project();
        let root = dir.path();
        put(root, "AGENTS.md", "说明\n");
        symlink("AGENTS.md", root.join("CLAUDE.md")).unwrap();
        promote(root, "u1", "标题", "正文").unwrap();
        put(root, "AGENTS.md", "只提到 docs/dozer-rules.md\n");
        let changes = plan_references(root).unwrap();
        assert_eq!(changes.len(), 1);
        commit(root, &changes).unwrap();
        assert!(get(root, "AGENTS.md").contains(CLAUDE_REF));
    }
}
