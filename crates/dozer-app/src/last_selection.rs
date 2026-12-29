//! 每个项目各自"上次打开的是哪一条"(Git Log 提交、会话、群聊),记到
//! `config_dir()/last_selection.json`,重启后打开面板时还是那一条。

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

dozer_core::scope!(LOG, module, "shell");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    pub git_commit: Option<String>,
    pub conversation: Option<String>,
    pub group_chat: Option<i64>,
}

pub struct Store {
    path: PathBuf,
    map: HashMap<i64, Selection>,
}

impl Store {
    pub fn load() -> Self {
        Self::load_from(dozer_core::paths::config_dir().join("last_selection.json"))
    }

    /// 读不到或读不懂就从空的开始:顶多回到"默认第一条"。
    pub fn load_from(path: PathBuf) -> Self {
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, map }
    }

    pub fn get(&self, project_id: i64) -> Selection {
        self.map.get(&project_id).cloned().unwrap_or_default()
    }

    /// 改一个项目的记录;内容没变就不写盘。
    pub fn update(&mut self, project_id: i64, change: impl FnOnce(&mut Selection)) {
        let mut next = self.get(project_id);
        change(&mut next);
        if next == self.get(project_id) {
            return;
        }
        self.map.insert(project_id, next);
        if let Err(e) = self.save() {
            dozer_core::log_warn!(LOG, error = %e, "保存上次打开的条目失败");
        }
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.path, serde_json::to_vec_pretty(&self.map)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_are_kept_per_project_across_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("last_selection.json");
        let mut store = Store::load_from(path.clone());
        assert_eq!(store.get(1), Selection::default());
        store.update(1, |s| s.git_commit = Some("abc".into()));
        store.update(2, |s| s.group_chat = Some(7));

        let again = Store::load_from(path);
        assert_eq!(again.get(1).git_commit.as_deref(), Some("abc"));
        assert_eq!(again.get(1).group_chat, None);
        assert_eq!(again.get(2).group_chat, Some(7));
    }
}
