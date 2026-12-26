//! Discover installed ACP entry points without starting a provider or reading credentials.
use crate::chat::LocalHost;
use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub external: bool,
    #[serde(skip)]
    launch: Launch,
}

#[derive(Clone)]
enum Launch {
    BuiltIn,
    LocalOpenCode(PathBuf),
    Stdio(AcpAgentConfig),
    Configured(String),
}

pub(crate) fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

pub fn discover() -> Vec<Provider> {
    let home = env::home_dir().unwrap_or_default();
    let mut dirs = vec![
        home.join(".opencode/bin"),
        home.join(".local/bin"),
        home.join(".bun/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    dirs.extend(
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()),
    );
    let mut providers = vec![];
    if let Ok(command) = env::var("MEMORA_ACP_AGENT")
        && !command.trim().is_empty()
    {
        providers.push(Provider {
            id: "custom".into(),
            name: "自定义 ACP".into(),
            external: true,
            launch: Launch::Configured(command),
        });
    }
    let mut installed = vec![];
    for (bin, name, args) in [
        ("opencode", "OpenCode", &["acp"][..]),
        ("codex-acp", "Codex", &[]),
        ("cursor-agent", "Cursor", &["acp"]),
        ("claude-agent-acp", "Claude Code", &[]),
        ("copilot", "GitHub Copilot", &["--acp", "--stdio"]),
        ("qodercli", "Qoder", &["--acp"]),
        ("qwen", "Qwen Code", &["--acp"]),
        ("gemini", "Gemini CLI", &["--acp"]),
    ] {
        let Some(path) = dirs.iter().map(|p| p.join(bin)).find(|p| executable(p)) else {
            continue;
        };
        if bin == "opencode"
            && cfg!(target_os = "macos")
            // Keep bearer credentials out of OpenCode config and arguments.
            && env::var_os("MEMORA_CHAT_KEY_FILE").is_none()
            && executable(Path::new("/usr/bin/sandbox-exec"))
        {
            providers.push(Provider {
                id: "local-opencode".into(),
                name: "OpenCode · 本机".into(),
                external: false,
                launch: Launch::LocalOpenCode(path.clone()),
            });
        }
        let mut config = AcpAgentConfig::new(path).args(args.iter().copied());
        if let Ok(path) = env::join_paths(&dirs) {
            config = config.env("PATH", path.to_string_lossy());
        }
        installed.push(Provider {
            id: bin.into(),
            name: name.into(),
            external: true,
            launch: Launch::Stdio(config),
        });
    }
    providers.push(Provider {
        id: "local".into(),
        name: "内置 · 本机".into(),
        external: false,
        launch: Launch::BuiltIn,
    });
    providers.extend(installed);
    providers
}

impl Provider {
    pub fn launch(
        self,
        cwd: &mut PathBuf,
        scratch: &mut Option<tempfile::TempDir>,
        host: &dyn LocalHost,
    ) -> Result<Option<AcpAgent>> {
        match self.launch {
            Launch::BuiltIn => Ok(None),
            Launch::Configured(command) => Ok(Some(
                command
                    .parse()
                    .map_err(|_| anyhow::anyhow!("无效的 ACP 启动命令"))?,
            )),
            Launch::Stdio(config) => Ok(Some(AcpAgent::new(config))),
            Launch::LocalOpenCode(path) => {
                let dir = tempfile::tempdir()?;
                let root = dir.path().canonicalize()?;
                *cwd = root.join("workspace");
                std::fs::create_dir(&*cwd)?;
                let model = host.resolve_model()?;
                let chat = host.chat_port();
                let config = json!({
                    "model":format!("local/{model}"),"small_model":format!("local/{model}"),
                    "enabled_providers":["local"],"permission":"deny",
                    "agent":{"build":{"prompt":"你是 Memora 本机问答助手。只根据对话和本轮提供的项目资料简洁回答，注明记忆编号或代码路径。没有工具和工作区访问权限，不尝试执行操作。","tools":{"*":false}}},
                    "provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"Local",
                        "options":{"baseURL":format!("http://127.0.0.1:{chat}/v1"),"apiKey":"local"},
                        "models":{(model.clone()):{"name":model,"limit":{"context":24576,"output":2048}}}}}
                });
                std::fs::write(root.join("config.json"), serde_json::to_vec(&config)?)?;
                // OpenCode also opens a loopback service on a dynamic port.
                let agent=AcpAgentConfig::new("/usr/bin/sandbox-exec")
                .args(["-p","(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip \"localhost:*\"))","/usr/bin/env","-i","-C"])
                .arg(cwd.to_string_lossy()).arg(format!("HOME={}",root.display()))
                .args(["PATH=/usr/bin:/bin:/opt/homebrew/bin","OPENCODE_DISABLE_MODELS_FETCH=1","OPENCODE_DISABLE_AUTOUPDATE=1","OPENCODE_DISABLE_DEFAULT_PLUGINS=1"])
                .arg(format!("OPENCODE_CONFIG={}/config.json",root.display()))
                .arg(path.to_string_lossy()).arg("acp");
                *scratch = Some(dir);
                Ok(Some(AcpAgent::new(agent)))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn configured(command: impl Into<String>) -> Self {
        Self {
            id: "custom".into(),
            name: "自定义 ACP".into(),
            external: true,
            launch: Launch::Configured(command.into()),
        }
    }

    #[cfg(test)]
    pub(crate) fn builtin() -> Self {
        Self {
            id: "local".into(),
            name: "内置 · 本机".into(),
            external: false,
            launch: Launch::BuiltIn,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::LocalHost;
    use std::sync::Mutex;

    static ENV: Mutex<()> = Mutex::new(());

    struct StubHost;

    impl LocalHost for StubHost {
        fn chat_port(&self) -> u16 {
            18884
        }
        fn requested_model(&self) -> String {
            "stub".into()
        }
        fn resolve_model(&self) -> Result<String> {
            Ok("stub".into())
        }
        fn stream_chat(
            &self,
            _history: &mut Vec<serde_json::Value>,
            _question: String,
            emit: &mut dyn FnMut(String) -> bool,
        ) -> Result<()> {
            let _ = emit("ok".into());
            Ok(())
        }
    }

    #[test]
    fn discovery_always_includes_the_builtin_local_agent() {
        let _guard = ENV.lock().unwrap();
        let providers = discover();
        let local = providers
            .iter()
            .find(|provider| provider.id == "local")
            .expect("built-in local agent");
        assert!(!local.external);
        assert_eq!(local.name, "内置 · 本机");
        let mut ids = providers
            .iter()
            .map(|provider| provider.id.as_str())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), providers.len());
    }

    #[test]
    fn custom_acp_command_is_discovered_without_starting_it() {
        let _guard = ENV.lock().unwrap();
        let previous = env::var_os("MEMORA_ACP_AGENT");
        unsafe { env::set_var("MEMORA_ACP_AGENT", "python3 -m fake_acp") };
        let providers = discover();
        match previous {
            Some(value) => unsafe { env::set_var("MEMORA_ACP_AGENT", value) },
            None => unsafe { env::remove_var("MEMORA_ACP_AGENT") },
        }
        let custom = providers
            .iter()
            .find(|provider| provider.id == "custom")
            .expect("custom ACP provider");
        assert!(custom.external);
        assert_eq!(custom.name, "自定义 ACP");
        let encoded = serde_json::to_value(custom).unwrap();
        assert_eq!(encoded["id"], "custom");
        assert_eq!(encoded["external"], true);
        assert!(encoded.get("launch").is_none());
    }

    #[test]
    fn blank_custom_command_is_ignored() {
        let _guard = ENV.lock().unwrap();
        let previous = env::var_os("MEMORA_ACP_AGENT");
        unsafe { env::set_var("MEMORA_ACP_AGENT", "   ") };
        let providers = discover();
        match previous {
            Some(value) => unsafe { env::set_var("MEMORA_ACP_AGENT", value) },
            None => unsafe { env::remove_var("MEMORA_ACP_AGENT") },
        }
        assert!(providers.iter().all(|provider| provider.id != "custom"));
    }

    #[test]
    fn invalid_configured_command_fails_before_spawn() {
        let mut cwd = PathBuf::from(".");
        let mut scratch = None;
        let error = Provider::configured("").launch(&mut cwd, &mut scratch, &StubHost);
        assert!(error.is_err());
        assert!(scratch.is_none());
    }

    #[test]
    fn builtin_launch_does_not_start_an_external_process() {
        let mut cwd = PathBuf::from(".");
        let mut scratch = None;
        let agent = Provider::builtin()
            .launch(&mut cwd, &mut scratch, &StubHost)
            .unwrap();
        assert!(agent.is_none());
        assert!(scratch.is_none());
    }

    #[test]
    fn executable_requires_a_runnable_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-agent");
        assert!(!executable(&missing));
        let file = dir.path().join("agent");
        std::fs::write(&file, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!executable(&file));
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(executable(&file));
        }
        #[cfg(not(unix))]
        assert!(executable(&file));
    }
}
