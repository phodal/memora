//! User login integration. No privileged install and no shell interpolation.
use anyhow::Result;
use std::path::Path;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn configure(_: &Path, _: &Path, _: &str, _: bool) -> Result<()> {
    anyhow::bail!("register 'memora daemon resume' with your user login scheduler on this platform")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn configure(home: &Path, db: &Path, project: &str, remove: bool) -> Result<()> {
    use anyhow::{Context, ensure};
    use std::{fs, io::Write};
    let key = blake3::hash(&serde_json::to_vec(&(db, project))?).to_hex();
    let label = format!("dev.memora.{}", &key[..24]);
    let exe = std::env::current_exe()?;
    let argv = [
        exe.to_str().context("invalid executable")?,
        "--db",
        db.to_str().context("invalid database")?,
        "--home",
        home.to_str().context("invalid home")?,
        "--project",
        project,
        "daemon",
        "resume",
    ];
    ensure!(
        argv.iter().all(|a| !a.chars().any(char::is_control)),
        "control characters in path"
    );
    #[cfg(target_os = "macos")]
    let (path, body) = {
        let args = argv
            .map(|s| {
                format!(
                    "<string>{}</string>",
                    s.replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                )
            })
            .join("");
        (
            home.join("Library/LaunchAgents")
                .join(format!("{label}.plist")),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>{label}</string><key>RunAtLoad</key><true/><key>ProgramArguments</key><array>{args}</array></dict></plist>"#
            ),
        )
    };
    #[cfg(target_os = "linux")]
    let (path, body) = {
        let args = argv
            .map(|s| {
                format!(
                    "\"{}\"",
                    s.replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace('%', "%%")
                        .replace('$', "$$")
                )
            })
            .join(" ");
        (
            home.join(".config/systemd/user")
                .join(format!("{label}.service")),
            format!(
                "[Unit]\nDescription=Memora {label}\n[Service]\nExecStart={args}\n[Install]\nWantedBy=default.target\n"
            ),
        )
    };
    let parent = path.parent().unwrap();
    if !remove {
        fs::create_dir_all(parent)?;
    }
    if parent.exists() {
        ensure!(
            parent.canonicalize()? == parent,
            "redirected startup directory"
        );
    }
    if path.symlink_metadata().is_ok() {
        ensure!(
            path.symlink_metadata()?.is_file() && fs::read_to_string(&path)? == body,
            "existing startup file differs"
        );
        if remove {
            fs::remove_file(&path)?;
        }
    } else if !remove {
        let mut file = fs::File::create_new(&path)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
    }
    #[cfg(target_os = "linux")]
    {
        let wants = parent.join("default.target.wants");
        if !remove {
            fs::create_dir_all(&wants)?;
        }
        if wants.exists() {
            ensure!(
                wants.canonicalize()? == wants,
                "redirected user unit directory"
            );
            let link = wants.join(path.file_name().unwrap());
            if link.symlink_metadata().is_ok() {
                ensure!(fs::read_link(&link)? == path, "unexpected user unit");
                if remove {
                    fs::remove_file(link)?;
                }
            } else if !remove {
                std::os::unix::fs::symlink(&path, link)?;
            }
        }
    }
    super::output(serde_json::json!({"autostart":!remove,"path":path,"effective":"next_login"}))
}
