//! 这个 MCP 进程替哪个项目、哪个会话干活。
//!
//! 环境变量 `DOZER_SESSION_ID` 只在"agent 进程是从某个 Dozer 终端会话里直接拉起 MCP"
//! 时才可靠。opencode 这类常驻服务(`opencode serve`)会替所有窗口拉起 MCP 子进程,
//! 子进程继承的是**服务启动那一刻**的环境:在别的项目目录里开的 opencode 窗口,
//! 拿到的仍是最早那个会话的 id,于是浏览器、待办、记忆全串到别的项目上。
//!
//! 工作目录不会错(agent 为每个窗口按其工作区目录启动 MCP),所以以它为准:
//! 工作目录落在某个已登记项目里,就归属该项目;落不进任何项目时才信环境变量。

use std::path::{Path, PathBuf};

use dozer_core::protocol::{AgentKind, ProjectInfo, SessionInfo};

/// 这次调用从哪条渠道来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// 从 Dozer 拉起的会话里来的(环境变量里的会话,或按工作目录改判到它)。
    Integrated,
    /// 进程里根本没有会话环境变量:外部 agent 靠工作目录归属(spec §7.6)。
    External,
}

/// 工具调用的归属:项目一定有,会话与 agent 可能无法确定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub project_id: i64,
    pub agent: AgentKind,
    /// 归属会话。工作目录改判了项目、又找不到该目录下的存活会话时为 `None`:
    /// 宁可缺,也不把别的项目的会话 id 记到这次调用上。
    pub session_id: Option<String>,
    pub channel: Channel,
}

/// 把路径规整成可比较的形式:解析符号链接(`/tmp` 与 `/private/tmp`)。路径本身
/// 不存在时,规整最深的已存在祖先,再接回剩下的部分。
pub fn normalize(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut current = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(current) {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                current = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// 包含 `cwd` 的项目里路径最长的那个(嵌套项目取最内层)。
pub fn project_for_cwd(projects: &[ProjectInfo], cwd: &Path) -> Option<i64> {
    projects
        .iter()
        .filter(|p| cwd.starts_with(normalize(Path::new(&p.path))))
        .max_by_key(|p| normalize(Path::new(&p.path)).components().count())
        .map(|p| p.id)
}

/// 纯决策:`env_session` 是环境变量指向的会话(可能不存在),`cwd` 是本进程工作目录。
pub fn resolve(
    env_session: Option<&SessionInfo>,
    sessions: &[SessionInfo],
    projects: &[ProjectInfo],
    cwd: Option<&Path>,
) -> anyhow::Result<Scope> {
    let cwd_project = cwd.and_then(|cwd| project_for_cwd(projects, cwd));
    let env_project = env_session.and_then(|s| s.project_id);
    match (cwd_project, env_project) {
        (Some(cwd_project), Some(env_project)) if cwd_project == env_project => {
            Ok(from_session(env_session.expect("project came from it")))
        }
        (Some(cwd_project), _) => {
            // 环境变量的会话不在这个项目里(或根本没有):改按工作目录判定。
            let own = cwd.and_then(|cwd| session_in_cwd(sessions, cwd_project, cwd));
            Ok(Scope {
                project_id: cwd_project,
                agent: own.map_or(AgentKind::Unknown, |s| s.agent),
                session_id: own.map(|s| s.id.clone()),
                channel: Channel::Integrated,
            })
        }
        (None, Some(_)) => Ok(from_session(env_session.expect("project came from it"))),
        (None, None) => match env_session {
            Some(_) => Err(anyhow::anyhow!("会话尚未归属任何项目")),
            None => Err(anyhow::anyhow!("会话不存在于 dozerd")),
        },
    }
}

/// 外部 agent(进程里没有 Dozer 会话环境变量)的归属:只看工作目录。
///
/// 签名里没有 `sessions`,所以不可能借用某个同目录存活会话——外部调用
/// 不是那个会话本身(spec §7.6,偏离 2)。
pub fn resolve_external(projects: &[ProjectInfo], cwd: Option<&Path>) -> anyhow::Result<Scope> {
    let cwd = cwd.ok_or_else(|| anyhow::anyhow!("无法确定工作目录"))?;
    let project_id = project_for_cwd(projects, &normalize(cwd))
        .ok_or_else(|| anyhow::anyhow!("{} 不在任何已登记的 Dozer 项目内", cwd.display()))?;
    Ok(Scope {
        project_id,
        agent: AgentKind::Unknown,
        session_id: None,
        channel: Channel::External,
    })
}

fn from_session(session: &SessionInfo) -> Scope {
    Scope {
        project_id: session.project_id.expect("checked by caller"),
        agent: session.agent,
        session_id: Some(session.id.clone()),
        channel: Channel::Integrated,
    }
}

/// 该项目里工作目录与 `cwd` 完全一致的存活会话,取最新的一个。
fn session_in_cwd<'a>(
    sessions: &'a [SessionInfo],
    project_id: i64,
    cwd: &Path,
) -> Option<&'a SessionInfo> {
    sessions
        .iter()
        .filter(|s| s.alive && s.project_id == Some(project_id))
        .filter(|s| normalize(Path::new(&s.cwd)) == cwd)
        .max_by_key(|s| s.created_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: i64, path: &str) -> ProjectInfo {
        ProjectInfo {
            id,
            path: path.into(),
            name: format!("p{id}"),
            last_active_ms: 0,
            created_ms: 0,
            updated_ms: 0,
        }
    }

    fn session(id: &str, project_id: Option<i64>, cwd: &str, agent: AgentKind) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            name: id.into(),
            command: "sh".into(),
            cwd: cwd.into(),
            alive: true,
            created_ms: 1,
            agent_state: Default::default(),
            transcript_path: None,
            project_id,
            agent,
        }
    }

    fn projects() -> Vec<ProjectInfo> {
        vec![
            project(1, "/work/dozer"),
            project(2, "/work/anrong"),
            project(3, "/work/dozer/vendor/inner"),
        ]
    }

    #[test]
    fn normalize_resolves_links_above_a_missing_tail() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(normalize(&dir.path().join("a/b")), real.join("a/b"));
        assert_eq!(
            normalize(Path::new("/no/such/place")),
            Path::new("/no/such/place")
        );
    }

    #[test]
    fn a_matching_cwd_keeps_the_env_session() {
        let env = session("s1", Some(1), "/work/dozer", AgentKind::Claude);
        let scope = resolve(
            Some(&env),
            std::slice::from_ref(&env),
            &projects(),
            Some(Path::new("/work/dozer/crates/x")),
        )
        .unwrap();
        assert_eq!(scope.project_id, 1);
        assert_eq!(scope.session_id.as_deref(), Some("s1"));
        assert_eq!(scope.agent, AgentKind::Claude);
        assert_eq!(scope.channel, Channel::Integrated);
    }

    #[test]
    fn a_cwd_in_another_project_overrides_the_env_session() {
        // opencode 常驻服务:环境变量是 dozer 项目的会话,窗口却开在 anrong 目录。
        let env = session("s1", Some(1), "/work/dozer", AgentKind::Opencode);
        let scope = resolve(
            Some(&env),
            std::slice::from_ref(&env),
            &projects(),
            Some(Path::new("/work/anrong")),
        )
        .unwrap();
        assert_eq!(scope.project_id, 2);
        // 找不到 anrong 目录下的会话,就不能把 s1 记到这次调用上。
        assert_eq!(scope.session_id, None);
        assert_eq!(scope.agent, AgentKind::Unknown);
        assert_eq!(
            scope.channel,
            Channel::Integrated,
            "有会话环境变量时仍是内部渠道(只是按工作目录改了项目)"
        );
    }

    #[test]
    fn an_override_adopts_the_live_session_started_in_that_directory() {
        let env = session("s1", Some(1), "/work/dozer", AgentKind::Opencode);
        let mine = session("s2", Some(2), "/work/anrong", AgentKind::Opencode);
        let mut old = session("s3", Some(2), "/work/anrong", AgentKind::Claude);
        old.created_ms = 0;
        let mut dead = session("s4", Some(2), "/work/anrong", AgentKind::Codex);
        dead.alive = false;
        dead.created_ms = 9;
        let sessions = vec![env.clone(), old, mine, dead];
        let scope = resolve(
            Some(&env),
            &sessions,
            &projects(),
            Some(Path::new("/work/anrong")),
        )
        .unwrap();
        assert_eq!(scope.session_id.as_deref(), Some("s2"));
        assert_eq!(scope.agent, AgentKind::Opencode);
    }

    #[test]
    fn nested_projects_resolve_to_the_innermost() {
        let scope = resolve(
            None,
            &[],
            &projects(),
            Some(Path::new("/work/dozer/vendor/inner/src")),
        )
        .unwrap();
        assert_eq!(scope.project_id, 3);
    }

    #[test]
    fn a_sibling_with_a_shared_name_prefix_is_not_inside_the_project() {
        // `/work/dozer-old` 不在 `/work/dozer` 里(按路径段比较,不是按字符串前缀)。
        let env = session("s1", Some(1), "/work/dozer", AgentKind::Claude);
        let scope = resolve(
            Some(&env),
            std::slice::from_ref(&env),
            &projects(),
            Some(Path::new("/work/dozer-old")),
        )
        .unwrap();
        assert_eq!(
            scope.project_id, 1,
            "not in any project: the env session wins"
        );
        assert_eq!(scope.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn a_cwd_outside_every_project_trusts_the_env_session() {
        let env = session("s1", Some(2), "/work/anrong", AgentKind::Claude);
        let scope = resolve(
            Some(&env),
            std::slice::from_ref(&env),
            &projects(),
            Some(Path::new("/Users/someone")),
        )
        .unwrap();
        assert_eq!(scope.project_id, 2);
        assert_eq!(scope.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn without_a_cwd_the_env_session_decides() {
        let env = session("s1", Some(2), "/work/anrong", AgentKind::Claude);
        let scope = resolve(Some(&env), std::slice::from_ref(&env), &projects(), None).unwrap();
        assert_eq!(scope.project_id, 2);
    }

    #[test]
    fn a_cwd_project_rescues_a_missing_or_orphan_env_session() {
        let orphan = session("s1", None, "/work/dozer", AgentKind::Claude);
        let scope = resolve(
            Some(&orphan),
            std::slice::from_ref(&orphan),
            &projects(),
            Some(Path::new("/work/dozer")),
        )
        .unwrap();
        assert_eq!(scope.project_id, 1);
        let scope = resolve(None, &[], &projects(), Some(Path::new("/work/anrong"))).unwrap();
        assert_eq!(scope.project_id, 2);
    }

    #[test]
    fn nothing_to_go_on_is_an_error() {
        let orphan = session("s1", None, "/x", AgentKind::Claude);
        assert!(resolve(Some(&orphan), &[], &projects(), Some(Path::new("/x"))).is_err());
        assert!(resolve(None, &[], &projects(), Some(Path::new("/x"))).is_err());
    }

    #[test]
    fn external_scope_uses_the_innermost_project_and_no_session() {
        let scope =
            resolve_external(&projects(), Some(Path::new("/work/dozer/vendor/inner/src"))).unwrap();
        assert_eq!(scope.project_id, 3);
        assert_eq!(scope.session_id, None);
        assert_eq!(scope.agent, AgentKind::Unknown);
        assert_eq!(scope.channel, Channel::External);
    }

    #[test]
    fn external_scope_ignores_a_live_session_in_the_same_directory() {
        // 外部 agent 的进程里没有会话;即使某个 Dozer 会话的 cwd 恰好相同,
        // 也不能把这次调用算成那个会话(spec §7.6 偏离 2)。
        let live = session("s1", Some(1), "/work/dozer", AgentKind::Claude);
        assert!(live.alive);
        let scope = resolve_external(&projects(), Some(Path::new("/work/dozer"))).unwrap();
        assert_eq!(scope.session_id, None);
        assert_eq!(scope.agent, AgentKind::Unknown);
        assert_eq!(scope.channel, Channel::External);
    }

    #[test]
    fn external_scope_outside_every_project_is_an_error_naming_the_cwd() {
        let error = resolve_external(&projects(), Some(Path::new("/elsewhere"))).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("/elsewhere"), "{message}");
        assert!(
            message.contains("不在任何已登记的 Dozer 项目内"),
            "{message}"
        );
    }

    #[test]
    fn external_scope_without_a_cwd_is_an_error() {
        let error = resolve_external(&projects(), None).unwrap_err();
        assert!(error.to_string().contains("无法确定工作目录"));
    }
}
