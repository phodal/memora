//! Project-local MCP setup. Never expose existing config contents to the WebView.
use crate::library::Library;

use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    Codex,
    Claude,
    Cursor,
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

impl Client {
    fn target(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => ("codex", ".codex/config.toml"),
            Self::Claude => ("claude", ".mcp.json"),
            Self::Cursor => ("cursor", ".cursor/mcp.json"),
        }
    }

    fn config(
        self,
        executable: &str,
        project: &str,
        db: &str,
        context_only: bool,
    ) -> Result<String> {
        let mut args = vec![
            "--project",
            project,
            "--db",
            db,
            "mcp",
            "--agent",
            self.target().0,
        ];
        // Keep the original memory server usable when snippets are merged by hand.
        let server = if context_only {
            args.push("--context-only");
            "memora_context"
        } else {
            "memora"
        };
        let text = match self {
            Self::Codex => format!(
                "[mcp_servers.{server}]\ncommand = {}\nargs = {}",
                serde_json::to_string(executable)?,
                serde_json::to_string(&args)?
            ),
            _ => serde_json::to_string_pretty(
                &json!({"mcpServers":{(server):{"command":executable,"args":args}}}),
            )?,
        };
        Ok(text + "\n")
    }

    fn hook_snippet(self, executable: &str, project: &str, db: &str) -> Result<Value> {
        let pre = format!(
            "{} --project {} --db {} hook pre-edit",
            shell_quote(executable),
            shell_quote(project),
            shell_quote(db)
        );
        let post = format!(
            "{} --project {} --db {} hook post-failure",
            shell_quote(executable),
            shell_quote(project),
            shell_quote(db)
        );
        Ok(match self {
            Self::Claude => json!({
                "hooks": {
                    "PreToolUse": [{
                        "matcher": "Edit|Write",
                        "hooks": [{"type": "command", "command": pre}]
                    }],
                    "PostToolUseFailure": [{
                        "hooks": [{"type": "command", "command": post}]
                    }]
                }
            }),
            Self::Codex => json!({
                "hooks": {
                    "pre_edit": pre,
                    "post_failure": post
                }
            }),
            Self::Cursor => json!({
                "hooks": {
                    "pre_edit": pre,
                    "post_failure": post
                }
            }),
        })
    }

    pub(crate) fn setup(
        self,
        library: &Library,
        project: &str,
        install: bool,
        hooks: bool,
        context_only: bool,
    ) -> Result<Value> {
        ensure!(!(context_only && hooks), "上下文接入不包含写入 Hook");
        let (agent, relative) = self.target();
        let root = Path::new(project);
        ensure!(
            memora_memory::MemoryStore::directory(root)? == project,
            "项目目录已变更"
        );
        ensure!(
            root != library.home && std::env::home_dir().as_deref() != Some(root),
            "请先打开具体项目，不能在用户主目录安装"
        );
        let path = root.join(relative);
        let parent = path.parent().context("配置目录不可用")?;
        ensure!(
            !parent.is_symlink() && !path.is_symlink(),
            "无法在符号链接中管理配置"
        );
        let db = Path::new(library.db.path().context("需要本地数据库")?).canonicalize()?;
        let executable = std::env::current_exe()?;
        let text = self.config(
            executable.to_str().context("无效的程序路径")?,
            project,
            db.to_str().context("无效的数据库路径")?,
            context_only,
        )?;
        if install {
            fs::create_dir_all(parent)?;
            let mut file =
                fs::File::create_new(&path).context("无法创建文件。已有配置请手动合并")?;
            file.write_all(text.as_bytes())?;
        }
        let state = if !path.try_exists()? {
            "missing"
        } else if fs::metadata(&path)?.len() == text.len() as u64
            && fs::read(&path)? == text.as_bytes()
        {
            "matching"
        } else {
            "existing"
        };
        let last_call: Option<i64> = library
            .db
            .query_row(
                "SELECT last_call FROM mcp_activity WHERE project=? AND client=?",
                params![project, agent],
                |r| r.get(0),
            )
            .optional()?;
        let mut payload =
            json!({"file":relative,"config":text,"state":state,"last_call":last_call});
        if hooks {
            payload["hook_config"] = self.hook_snippet(
                executable.to_str().context("无效的程序路径")?,
                project,
                db.to_str().context("无效的数据库路径")?,
            )?;
        }
        Ok(payload)
    }
}

#[test]
fn configuration_is_project_scoped_and_preserves_existing_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("Demo 项目");
    fs::create_dir(&root)?;
    let project = memora_memory::MemoryStore::directory(&root)?;
    let lib = Library::new(
        memora_memory::MemoryStore::database(home.join("db"))?,
        home,
        None,
    )?;
    for client in [Client::Codex, Client::Claude, Client::Cursor] {
        let (name, relative) = client.target();
        let context = client.setup(&lib, &project, false, false, true)?;
        let snippet = context["config"].as_str().unwrap();
        assert!(snippet.contains("memora_context") && snippet.contains("--context-only"));
        assert!(client.setup(&lib, &project, true, true, true).is_err());
        let preview = client.setup(&lib, &project, false, false, false)?;
        assert_eq!(preview["state"], "missing");
        assert!(!root.join(relative).exists());
        let installed = client.setup(&lib, &project, true, false, false)?;
        assert_eq!(installed["state"], "matching");
        let text = fs::read_to_string(root.join(relative))?;
        assert_eq!(preview["config"], text);
        assert!(text.contains(name));
        if !matches!(client, Client::Codex) {
            let json: Value = serde_json::from_str(&text)?;
            assert_eq!(json["mcpServers"]["memora"]["args"][1], project);
        }
        fs::write(root.join(relative), "private settings")?;
        assert!(client.setup(&lib, &project, true, false, true).is_err());
        assert!(client.setup(&lib, &project, true, false, false).is_err());
        let info = client.setup(&lib, &project, false, false, false)?;
        let hooked = client.setup(&lib, &project, false, true, false)?;
        assert!(hooked["hook_config"]["hooks"].is_object());
        let snippet = hooked["hook_config"].to_string();
        assert!(snippet.contains('\''), "{snippet}");
        assert_eq!(info["state"], "existing");
        assert_eq!(info["state"], "existing");
        assert!(!info.to_string().contains("private settings"));
        assert_eq!(fs::read_to_string(root.join(relative))?, "private settings");
    }
    Ok(())
}
