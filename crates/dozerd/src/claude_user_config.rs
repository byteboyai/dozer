//! 群聊用 `--restricted` 调 Claude,它忽略用户 settings。这里只把"连哪个服务、
//! 用哪个模型"那部分读出来带回:`env` 可能含令牌,只能作为子进程环境变量,
//! 不进命令行参数(`ps` 可见)。项目级 settings 一律不带。

use std::path::PathBuf;

use serde_json::Value;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ClaudeUserConfig {
    pub(crate) env: Vec<(String, String)>,
    pub(crate) model: Option<String>,
    pub(crate) api_key_helper: Option<String>,
}

/// 读 `$CLAUDE_CONFIG_DIR/settings.json`(缺省 `~/.claude`)。读不到或解析失败
/// 时什么都不带。
pub(crate) fn load() -> ClaudeUserConfig {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")));
    dir.and_then(|dir| std::fs::read_to_string(dir.join("settings.json")).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// Codebuddy 的 `~/.codebuddy/settings.json` 同形,同样只带回模型与 `env`。
pub(crate) fn load_codebuddy() -> ClaudeUserConfig {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".codebuddy/settings.json"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| ClaudeUserConfig {
            api_key_helper: None,
            ..parse(&text)
        })
        .unwrap_or_default()
}

pub(crate) fn parse(json: &str) -> ClaudeUserConfig {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return ClaudeUserConfig::default();
    };
    let text = |key: &str| root[key].as_str().map(str::to_owned);
    ClaudeUserConfig {
        env: root["env"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect(),
        model: text("model"),
        api_key_helper: text("apiKeyHelper"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_env_model_and_key_helper() {
        let out = parse(
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://x"},"model":"m-1",
                "apiKeyHelper":"/bin/key","permissions":{"allow":["Read"]},"hooks":{}}"#,
        );
        assert_eq!(
            out.env,
            vec![("ANTHROPIC_BASE_URL".to_string(), "https://x".to_string())]
        );
        assert_eq!(out.model.as_deref(), Some("m-1"));
        assert_eq!(out.api_key_helper.as_deref(), Some("/bin/key"));
    }

    #[test]
    fn non_string_env_values_and_bad_json_are_ignored() {
        let out = parse(r#"{"env":{"A":1,"B":"b"},"model":7}"#);
        assert_eq!(out.env, vec![("B".to_string(), "b".to_string())]);
        assert_eq!(out.model, None);
        assert_eq!(parse("{not json"), ClaudeUserConfig::default());
    }
}
