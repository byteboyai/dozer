//! 群聊用 `--ignore-user-config` 调 Codex(不加载用户的 MCP/hooks/插件),这里
//! 只把用户配置里「用哪个模型、连哪个服务商」那部分读出来,重新传给这次调用。
//!
//! 服务商里直接写着的令牌与请求头**不能**进命令行参数(`ps` 可见),改为放进子
//! 进程环境变量,配置里只引用变量名。

use std::path::PathBuf;
use toml::{Table, Value};

/// 原样转传的顶层键。
const CARRIED_KEYS: [&str; 8] = [
    "model",
    "model_provider",
    "model_reasoning_effort",
    "service_tier",
    "openai_base_url",
    "chatgpt_base_url",
    "preferred_auth_method",
    "forced_login_method",
];

const TOKEN_ENV: &str = "DOZER_GROUP_CODEX_TOKEN";
const HEADER_ENV_PREFIX: &str = "DOZER_GROUP_CODEX_HEADER_";

/// `-c` 的取值列表,以及子进程需要的环境变量。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CodexOverrides {
    pub(crate) config: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
}

/// 读 `$CODEX_HOME/config.toml`(缺省 `~/.codex`)。读不到或解析失败时什么都
/// 不带,Codex 用默认模型。
pub(crate) fn load() -> CodexOverrides {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")));
    home.and_then(|dir| std::fs::read_to_string(dir.join("config.toml")).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

pub(crate) fn parse(text: &str) -> CodexOverrides {
    let mut out = CodexOverrides::default();
    let Ok(table) = text.parse::<Table>() else {
        return out;
    };
    for key in CARRIED_KEYS {
        if let Some(value) = table.get(key) {
            out.config.push(format!("{key}={value}"));
        }
    }
    // 只带当前选中的那个服务商。
    let selected = table.get("model_provider").and_then(Value::as_str);
    let provider = selected.and_then(|name| {
        table
            .get("model_providers")?
            .get(name)?
            .as_table()
            .map(|t| (name, t.clone()))
    });
    if let Some((name, mut provider)) = provider {
        move_secrets_to_env(&mut provider, &mut out.env);
        let mut providers = Table::new();
        providers.insert(name.to_string(), Value::Table(provider));
        out.config
            .push(format!("model_providers={}", Value::Table(providers)));
    }
    out
}

fn move_secrets_to_env(provider: &mut Table, env: &mut Vec<(String, String)>) {
    if let Some(Value::String(token)) = provider.remove("experimental_bearer_token") {
        env.push((TOKEN_ENV.to_string(), token));
        provider.insert("env_key".into(), Value::String(TOKEN_ENV.into()));
    }
    if let Some(Value::Table(headers)) = provider.remove("http_headers") {
        let mut from_env = match provider.remove("env_http_headers") {
            Some(Value::Table(t)) => t,
            _ => Table::new(),
        };
        for (index, (header, value)) in headers.into_iter().enumerate() {
            let Value::String(value) = value else {
                continue;
            };
            let var = format!("{HEADER_ENV_PREFIX}{index}");
            env.push((var.clone(), value));
            from_env.insert(header, Value::String(var));
        }
        provider.insert("env_http_headers".into(), Value::Table(from_env));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_model_settings_and_ignores_the_rest() {
        let out = parse(
            r#"
            model = "m-1"
            model_reasoning_effort = "high"
            approval_policy = "never"
            sandbox_mode = "danger-full-access"
            [mcp_servers.other]
            command = "x"
            "#,
        );
        assert_eq!(
            out.config,
            vec![r#"model="m-1""#, r#"model_reasoning_effort="high""#]
        );
        assert!(out.env.is_empty());
    }

    #[test]
    fn carries_only_the_selected_provider_and_keeps_secrets_out_of_args() {
        let out = parse(
            r#"
            model_provider = "my.proxy"
            [model_providers."my.proxy"]
            base_url = "http://localhost:1/v1"
            experimental_bearer_token = "SECRET-TOKEN"
            http_headers = { "x-key" = "SECRET-HEADER" }
            [model_providers.unused]
            base_url = "http://unused"
            "#,
        );
        let joined = out.config.join("\n");
        assert!(!joined.contains("SECRET"), "{joined}");
        assert!(!joined.contains("unused"), "{joined}");
        let providers = out.config.last().unwrap();
        let value = providers.strip_prefix("model_providers=").unwrap();
        let parsed: Table = format!("p = {value}").parse().expect("内联 TOML 可回读");
        let p = &parsed["p"]["my.proxy"];
        assert_eq!(p["env_key"].as_str(), Some(TOKEN_ENV));
        assert_eq!(
            p["env_http_headers"]["x-key"].as_str(),
            Some("DOZER_GROUP_CODEX_HEADER_0")
        );
        assert_eq!(
            out.env,
            vec![
                (TOKEN_ENV.to_string(), "SECRET-TOKEN".to_string()),
                (
                    "DOZER_GROUP_CODEX_HEADER_0".to_string(),
                    "SECRET-HEADER".to_string()
                ),
            ]
        );
    }

    #[test]
    fn broken_config_carries_nothing() {
        assert_eq!(parse("model = "), CodexOverrides::default());
    }
}
