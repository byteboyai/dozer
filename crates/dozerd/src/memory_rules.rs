//! 共享记忆与项目规则文件的编排:提升、移出、处理不一致,以及对规则条目的
//! 普通编辑/review/删除如何同步到文件。文件层在 `project_rules`,条目在 `MemoryStore`。
//!
//! 顺序固定为:核对一切拒绝条件 → 写文件 → 改库。改库失败时文件已经改了,下次
//! 列表会显示不一致;反过来(库改了而文件没改)哈希仍然相符,就看不出来了。

use crate::memory::{MemoryStore, RuleLink};
use crate::project_rules::{self, RULES_PATH, Section};
use crate::projects::ProjectStore;
use dozer_core::protocol::{
    MemoryDetail, MemoryInfo, MemoryWrite, ProjectRule, ReviewAction, ReviewState, RuleDrift,
    RuleFileChange, RuleResolution,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// 预览时还没有真正的 uuid。
const PREVIEW_UUID: &str = "new";

/// 人看到的小节与文件现状不符。
const SEEN_CHANGED: &str = "里的这条规则与你看到的不同,请重新加载后再操作";
/// 对规则条目的普通操作碰上不一致。
const DRIFTED: &str = "里的这条规则被改动或删除过,请先在项目规则里处理";
/// 同上,但条目还挂着修订:处理不一致又要求先没有修订,得把出路说清楚。
const DRIFTED_WITH_REVISION: &str =
    "里的这条规则被改动或删除过,不能接受修订;请先丢弃修订再处理规则,或把它移出规则";

dozer_core::scope!(LOG, module, "memory");

/// 规则操作与一切记忆写入共用的锁:核对条目之后、写文件之前,agent 若能插进一条
/// 修订,文件写完库就改不了了。持锁期间不要再调用本模块的公开方法。
pub(crate) struct ProjectSerial(Arc<Mutex<()>>);

impl ProjectSerial {
    pub(crate) fn lock(&self) -> MutexGuard<'_, ()> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 每个项目各一把串行锁:锁内会读项目文件,一个项目挂在卡死的网络盘上时
/// 不能阻塞其它项目的记忆与规则操作。
pub(crate) fn serial(project_id: i64) -> ProjectSerial {
    use std::collections::HashMap;
    use std::sync::{Arc, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<i64, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(|e| e.into_inner());
    let gate = map
        .entry(project_id)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone();
    ProjectSerial(gate)
}

pub(crate) struct MemoryRules<'a> {
    pub memories: &'a MemoryStore,
    pub projects: &'a ProjectStore,
}

impl MemoryRules<'_> {
    /// 文件里每个小节一条,再加上有链接但文件里没有的条目。只读。
    pub fn list(&self, project_id: i64) -> Result<Vec<ProjectRule>, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let sections = project_rules::read_sections(&self.root(project_id)?)?;
        let mut links = self.memories.rule_links(project_id).map_err(text)?;
        let mut rules = Vec::new();
        for section in sections {
            let linked = links.iter().position(|(_, link)| link.uuid == section.uuid);
            let linked = linked.map(|i| links.remove(i));
            let drift = match &linked {
                Some((_, link)) if link.hash != section.hash => RuleDrift::Edited,
                _ => RuleDrift::None,
            };
            let memory_id = linked.map(|(id, _)| id);
            let title = match memory_id {
                Some(id) if section.title.is_empty() => self.entry(project_id, id)?.title,
                _ => section.title,
            };
            rules.push(ProjectRule {
                uuid: section.uuid,
                memory_id,
                title,
                file_body: Some(section.body),
                file_hash: Some(section.hash),
                drift,
            });
        }
        for (id, link) in links {
            rules.push(ProjectRule {
                uuid: link.uuid,
                memory_id: Some(id),
                title: self.entry(project_id, id)?.title,
                file_body: None,
                file_hash: None,
                drift: RuleDrift::Missing,
            });
        }
        Ok(rules)
    }

    /// 补回丢失的引用会改动哪些文件。只读。
    pub fn preview_references(&self, project_id: i64) -> Result<Vec<RuleFileChange>, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        project_rules::plan_references(&self.root(project_id)?)
    }

    pub fn restore_references(
        &self,
        project_id: i64,
        expected: &[RuleFileChange],
    ) -> Result<(), String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let root = self.root(project_id)?;
        let changes = project_rules::plan_references(&root)?;
        if changes != expected {
            return Err("文件在预览之后变过,请重新查看再写入".into());
        }
        project_rules::commit(&root, &changes)
    }

    /// 本机标为规则、但 agent 从项目文件里读不到的条目:引用缺了(全部),或
    /// 小节不在文件里(那一条)。开工简报用它把这些条目放回索引;读不出来时
    /// 按读不到算。不加锁:只读,且不能让简报等在别的项目的规则操作后面。
    pub fn unread_rules(&self, project_id: i64, memories: &[MemoryInfo]) -> HashSet<i64> {
        let rules: HashSet<i64> = memories
            .iter()
            .filter(|m| m.review_state == ReviewState::Rule)
            .map(|m| m.id)
            .collect();
        if rules.is_empty() {
            return rules;
        }
        let readable = || -> Result<HashSet<i64>, String> {
            let root = self.root(project_id)?;
            if !project_rules::plan_references(&root)?.is_empty() {
                return Ok(HashSet::new());
            }
            let sections = project_rules::read_sections(&root)?;
            let links = self.memories.rule_links(project_id).map_err(text)?;
            Ok(links
                .into_iter()
                .filter(|(_, link)| sections.iter().any(|s| s.uuid == link.uuid))
                .map(|(id, _)| id)
                .collect())
        };
        match readable() {
            Ok(readable) => rules.difference(&readable).copied().collect(),
            Err(error) => {
                dozer_core::log_warn!(LOG, %error, "检查项目规则引用失败");
                rules
            }
        }
    }

    /// 认领规则文件里一条还没有本机条目的规则(项目移除后重开等情况)。
    /// `seen_hash` 是用户看到的 `ProjectRule::file_hash`,文件已变则拒绝。
    pub fn claim(
        &self,
        project_id: i64,
        uuid: &str,
        seen_hash: &str,
    ) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let root = self.root(project_id)?;
        let section = project_rules::read_sections(&root)?
            .into_iter()
            .find(|s| s.uuid == uuid)
            .ok_or_else(|| format!("{RULES_PATH} 里已没有这条规则,请重新加载后再认领"))?;
        if section.hash != seen_hash {
            return Err(format!(
                "{RULES_PATH} 里的这条规则已变化,请重新加载后再认领"
            ));
        }
        let link = RuleLink {
            uuid: section.uuid.clone(),
            hash: section.hash.clone(),
        };
        self.memories
            .claim_rule(project_id, &section.title, &section.body, &link, "user")
            .map_err(text)
    }

    pub fn preview(
        &self,
        project_id: i64,
        id: i64,
        title: &str,
        body: &str,
    ) -> Result<Vec<RuleFileChange>, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let version = self.entry(project_id, id)?.version_ms();
        self.memories
            .check_set_rule(project_id, id, version, title)
            .map_err(text)?;
        let root = self.root(project_id)?;
        let existing = self.existing_section(project_id, id, &root, title, body)?;
        let uuid = existing.as_ref().map_or(PREVIEW_UUID, |link| &link.uuid);
        project_rules::plan_upsert(&root, uuid, title, body)
    }

    /// 已是规则的条目则改写原来那一段,uuid 不变。
    pub fn promote(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        title: &str,
        body: &str,
    ) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        self.memories
            .check_set_rule(project_id, id, expected_ms, title)
            .map_err(text)?;
        let root = self.root(project_id)?;
        let existing = self.existing_section(project_id, id, &root, title, body)?;
        let seen = existing.as_ref().map(|link| link.hash.as_str());
        let uuid = match &existing {
            Some(link) => link.uuid.clone(),
            None => uuid::Uuid::new_v4().to_string(),
        };
        let changes = project_rules::plan_upsert(&root, &uuid, title, body)?;
        let link = new_link(&uuid, title, body)?;
        commit_section(&root, &changes, &link, seen, DRIFTED)?;
        self.memories
            .set_rule(project_id, id, expected_ms, title, body, &link)
            .map_err(|error| {
                // 刚加的小节没有条目认领,留着就成了一条没人管的规则。
                if existing.is_none()
                    && remove_section(&root, &uuid, Some(&link.hash), SEEN_CHANGED).is_ok()
                {
                    return format!("记忆没能保存,已从 {RULES_PATH} 撤回这条规则: {error}");
                }
                file_already_changed(error)
            })
    }

    /// 提升要写到的已有小节:条目自己的;没有则找内容一模一样、又不属于任何条目的
    /// (上次提升写完文件就中断了),认领它而不是再追加一份。`None` = 要新建。
    fn existing_section(
        &self,
        project_id: i64,
        id: i64,
        root: &Path,
        title: &str,
        body: &str,
    ) -> Result<Option<RuleLink>, String> {
        let links = self.memories.rule_links(project_id).map_err(text)?;
        if let Some((_, link)) = links.iter().find(|(entry_id, _)| *entry_id == id) {
            return Ok(Some(link.clone()));
        }
        let owned = |uuid: &str| links.iter().any(|(_, link)| link.uuid == uuid);
        // 不合法的内容(比如带标记)交给 `plan_upsert` 报错。
        let Ok(hash) = section_hash(title, body) else {
            return Ok(None);
        };
        let orphan = project_rules::read_sections(root)?
            .into_iter()
            .find(|s| s.hash == hash && !owned(&s.uuid));
        Ok(orphan.map(|s| RuleLink {
            uuid: s.uuid,
            hash: s.hash,
        }))
    }

    pub fn demote(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        seen_hash: Option<&str>,
    ) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        self.demote_locked(project_id, id, expected_ms, seen_hash)
    }

    fn demote_locked(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        seen_hash: Option<&str>,
    ) -> Result<MemoryDetail, String> {
        let (entry, link) = self.rule(project_id, id)?;
        check_version(&entry, expected_ms)?;
        remove_section(&self.root(project_id)?, &link.uuid, seen_hash, SEEN_CHANGED)?;
        self.memories
            .clear_rule(project_id, id, expected_ms)
            .map_err(after_removal(seen_hash))
    }

    pub fn resolve(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        seen_hash: Option<&str>,
        choice: RuleResolution,
    ) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        // 移出规则不换版本号,所以链接还在不在要单独看:否则旧界面上的处理会把
        // 已移出的条目又变回规则。
        let (entry, link) = self.rule(project_id, id)?;
        check_version(&entry, expected_ms)?;
        if choice != RuleResolution::Demote && entry.revision.is_some() {
            return Err(format!(
                "记忆有待审修订,请先丢弃修订,或把它移出规则: {}",
                entry.title
            ));
        }
        let root = self.root(project_id)?;
        let (title, body, link, failed): (_, _, _, fn(anyhow::Error) -> String) = match choice {
            RuleResolution::Demote => {
                return self.demote_locked(project_id, id, expected_ms, seen_hash);
            }
            RuleResolution::UseFile => {
                let section = check_seen(&root, &link.uuid, seen_hash, SEEN_CHANGED)?
                    .ok_or_else(|| format!("{RULES_PATH} 里已没有这条规则,无法采用文件内容"))?;
                if section.body.is_empty() {
                    return Err(format!("{RULES_PATH} 里的这条规则没有正文,无法采用"));
                }
                let title = if section.title.is_empty() {
                    entry.title
                } else {
                    section.title
                };
                let link = RuleLink {
                    uuid: link.uuid,
                    hash: section.hash,
                };
                (title, section.body, link, text)
            }
            RuleResolution::UseEntry => {
                self.memories
                    .check_set_rule(project_id, id, expected_ms, &entry.title)
                    .map_err(text)?;
                let link = write_section(
                    &root,
                    &link.uuid,
                    &entry.title,
                    &entry.body,
                    seen_hash,
                    SEEN_CHANGED,
                )?;
                (entry.title, entry.body, link, file_already_changed)
            }
        };
        self.memories
            .set_rule(project_id, id, expected_ms, &title, &body, &link)
            .map_err(failed)
    }

    /// `MemoryStore::save`;人编辑规则条目时同步小节,新建撞上规则的标题则拒绝:人没
    /// 看着那条规则,不能替他改仓库里的文件。agent 的写入只产生修订,不碰文件。
    pub fn save(&self, project_id: i64, write: &MemoryWrite) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let save = || self.memories.save(project_id, write);
        if write.actor != "user" {
            return save().map_err(text);
        }
        let rule = self.memories.rule_id_by_title(project_id, &write.title);
        let Some(id) = rule.map_err(text)? else {
            return save().map_err(text);
        };
        let Some(expected_ms) = write.expected_ms else {
            return Err(format!(
                "{RULES_PATH} 里已有同名规则,请打开那条规则进行编辑: {}",
                write.title
            ));
        };
        let (entry, link) = self.rule(project_id, id)?;
        check_version(&entry, expected_ms)?;
        self.rewrite(project_id, &entry, &link, &write.body, DRIFTED, save)
    }

    /// `MemoryStore::review`;对规则条目接受修订时改写小节,驳回与过时时删小节。
    pub fn review(
        &self,
        project_id: i64,
        id: i64,
        action: ReviewAction,
        expected_ms: u64,
    ) -> Result<MemoryDetail, String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let review = || self.memories.review(project_id, id, action, expected_ms);
        if self.link(project_id, id)?.is_none() {
            return review().map_err(text);
        }
        let (entry, link) = self.rule(project_id, id)?;
        match action {
            ReviewAction::Confirm | ReviewAction::DiscardRevision => review().map_err(text),
            ReviewAction::AcceptRevision => {
                check_version(&entry, expected_ms)?;
                let Some(revision) = &entry.revision else {
                    return Err(stale(&entry));
                };
                self.rewrite(
                    project_id,
                    &entry,
                    &link,
                    &revision.body,
                    DRIFTED_WITH_REVISION,
                    review,
                )
            }
            ReviewAction::Reject | ReviewAction::MarkObsolete => {
                check_version(&entry, expected_ms)?;
                self.detach(project_id, &link, review)
            }
        }
    }

    /// `MemoryStore::delete`;规则条目连同小节一起删。
    pub fn delete(
        &self,
        project_id: i64,
        id: i64,
        actor: &str,
        expected_ms: Option<u64>,
    ) -> Result<(), String> {
        let serial = serial(project_id);
        let _serial = serial.lock();
        let delete = || self.memories.delete(project_id, id, actor, expected_ms);
        match self.link(project_id, id)? {
            Some(link) => {
                if let Some(expected_ms) = expected_ms {
                    check_version(&self.entry(project_id, id)?, expected_ms)?;
                }
                self.detach(project_id, &link, delete)
            }
            None => delete().map_err(text),
        }
    }

    /// 把小节正文换成 `body`,再执行 `update` 并更新记下的哈希。`update` 自己会换
    /// 版本号、记历史,所以不用 `set_rule`。
    fn rewrite(
        &self,
        project_id: i64,
        entry: &MemoryDetail,
        link: &RuleLink,
        body: &str,
        mismatch: &str,
        update: impl FnOnce() -> anyhow::Result<MemoryDetail>,
    ) -> Result<MemoryDetail, String> {
        let root = self.root(project_id)?;
        let seen = Some(link.hash.as_str());
        let link = write_section(&root, &link.uuid, &entry.title, body, seen, mismatch)?;
        update()
            .and_then(|detail| {
                self.memories
                    .set_rule_hash(project_id, entry.id, &link.hash)?;
                Ok(detail)
            })
            .map_err(file_already_changed)
    }

    /// 删掉小节再执行 `update`。小节被手工改过则拒绝;已经不在了就只改库。
    fn detach<T>(
        &self,
        project_id: i64,
        link: &RuleLink,
        update: impl FnOnce() -> anyhow::Result<T>,
    ) -> Result<T, String> {
        let root = self.root(project_id)?;
        let present = find_section(&root, &link.uuid)?.is_some();
        let seen = present.then_some(link.hash.as_str());
        remove_section(&root, &link.uuid, seen, DRIFTED)?;
        update().map_err(after_removal(seen))
    }

    fn root(&self, project_id: i64) -> Result<PathBuf, String> {
        self.projects
            .path_of(project_id)
            .map_err(text)?
            .map(PathBuf::from)
            .ok_or_else(|| format!("项目不存在: {project_id}"))
    }

    fn entry(&self, project_id: i64, id: i64) -> Result<MemoryDetail, String> {
        self.memories.get(project_id, id).map_err(text)
    }

    fn link(&self, project_id: i64, id: i64) -> Result<Option<RuleLink>, String> {
        self.memories.rule_link(project_id, id).map_err(text)
    }

    /// 规则条目及其链接;不是规则则 `Err`。
    fn rule(&self, project_id: i64, id: i64) -> Result<(MemoryDetail, RuleLink), String> {
        let entry = self.entry(project_id, id)?;
        match self.link(project_id, id)? {
            Some(link) => Ok((entry, link)),
            None => Err(format!(
                "这条记忆已不是项目规则,请重新加载: {}",
                entry.title
            )),
        }
    }
}

fn text(error: anyhow::Error) -> String {
    error.to_string()
}

fn file_already_changed(error: anyhow::Error) -> String {
    format!("{RULES_PATH} 已更新,但记忆没能保存,请重新加载后查看: {error}")
}

/// 删小节之后改库失败的说法;`removed` 为 `None` 表示文件没动过。
fn after_removal(removed: Option<&str>) -> fn(anyhow::Error) -> String {
    if removed.is_some() {
        file_already_changed
    } else {
        text
    }
}

fn stale(entry: &MemoryDetail) -> String {
    format!("记忆已变化,请重新加载后再操作: {}", entry.title)
}

fn check_version(entry: &MemoryDetail, expected_ms: u64) -> Result<(), String> {
    if entry.version_ms() == expected_ms {
        Ok(())
    } else {
        Err(stale(entry))
    }
}

fn find_section(root: &Path, uuid: &str) -> Result<Option<Section>, String> {
    let sections = project_rules::read_sections(root)?;
    Ok(sections.into_iter().find(|s| s.uuid == uuid))
}

/// 文件里的小节必须是 `seen` 那一版(`None` = 必须不存在),返回它。
fn check_seen(
    root: &Path,
    uuid: &str,
    seen: Option<&str>,
    mismatch: &str,
) -> Result<Option<Section>, String> {
    let section = find_section(root, uuid)?;
    if section.as_ref().map(|s| s.hash.as_str()) != seen {
        return Err(format!("{RULES_PATH} {mismatch}"));
    }
    Ok(section)
}

/// 这份标题正文写进文件后的小节哈希,与 uuid 无关。
fn section_hash(title: &str, body: &str) -> Result<String, String> {
    let written = project_rules::parse(&project_rules::render_section(PREVIEW_UUID, title, body))?;
    let section = written.into_iter().next().ok_or("规则内容无法解析")?;
    Ok(section.hash)
}

fn new_link(uuid: &str, title: &str, body: &str) -> Result<RuleLink, String> {
    Ok(RuleLink {
        uuid: uuid.to_string(),
        hash: section_hash(title, body)?,
    })
}

/// 改写已是规则的条目的小节,返回新的链接。人没有看过预览,所以只动规则文件,
/// 不补写也不改 `CLAUDE.md`/`AGENTS.md` 里的引用;那是提升的事。
fn write_section(
    root: &Path,
    uuid: &str,
    title: &str,
    body: &str,
    seen: Option<&str>,
    mismatch: &str,
) -> Result<RuleLink, String> {
    let changes = project_rules::plan_section(root, uuid, title, body)?;
    let link = new_link(uuid, title, body)?;
    commit_section(root, &changes, &link, seen, mismatch)?;
    Ok(link)
}

/// 核对小节仍是 `seen` 那一版,再落盘。
///
/// 改动要先算好再传进来:`commit` 只保证文件与算改动时一致,先核对的话,核对与
/// 计算之间的手工修改会被当成基准盖掉。`remove_section` 同理。
fn commit_section(
    root: &Path,
    changes: &[RuleFileChange],
    link: &RuleLink,
    seen: Option<&str>,
    mismatch: &str,
) -> Result<(), String> {
    check_seen(root, &link.uuid, seen, mismatch)?;
    project_rules::commit(root, changes)
}

fn remove_section(
    root: &Path,
    uuid: &str,
    seen: Option<&str>,
    mismatch: &str,
) -> Result<(), String> {
    // 文件里本就没有:不走 `plan_remove`,它会因为别的文件有问题而拒绝。
    if seen.is_none() {
        return check_seen(root, uuid, None, mismatch).map(|_| ());
    }
    let changes = project_rules::plan_remove(root, uuid)?;
    check_seen(root, uuid, seen, mismatch)?;
    project_rules::commit(root, &changes)
}
