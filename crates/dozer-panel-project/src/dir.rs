//! 项目里放面板数据的目录。Dozer 用 `.dozer`(默认,整个目录归面板所有);别的产品在启动时
//! [`configure`] 自己的名字(Digger 用 `.digger`,目录里还有它的稿件数据库,不归面板所有)。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectDir {
    pub name: &'static str,
    /// 目录是否整个归面板所有:是则删除项目时整个移走,否则只移走面板自己写的文件。
    pub exclusive: bool,
}

pub const DEFAULT: ProjectDir = ProjectDir {
    name: ".dozer",
    exclusive: true,
};

/// 面板在目录里写的文件。
pub const DESCRIPTION_FILE: &str = "description.md";
pub const LINKS_FILE: &str = "links.json";

static CONFIGURED: OnceLock<ProjectDir> = OnceLock::new();

/// 进程启动时设一次;之后的调用被忽略。
pub fn configure(dir: ProjectDir) {
    let _ = CONFIGURED.set(dir);
}

pub fn current() -> ProjectDir {
    CONFIGURED.get().copied().unwrap_or(DEFAULT)
}

/// `repo` 里的面板目录(不保证存在)。
pub fn path(repo: &Path) -> PathBuf {
    repo.join(current().name)
}

/// 删除项目时要移进废纸篓的、确实存在的路径。
pub fn delete_targets(repo: &Path, dir: ProjectDir) -> Vec<PathBuf> {
    let root = repo.join(dir.name);
    let candidates = if dir.exclusive {
        vec![root]
    } else {
        vec![root.join(DESCRIPTION_FILE), root.join(LINKS_FILE)]
    };
    candidates.into_iter().filter(|p| p.exists()).collect()
}
