use anyhow::{Result, ensure};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn identity(data_dir: &Path, environment: bool) -> Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"));
    command.env("AIDESK_SERVER_URL", "http://127.0.0.1:9");
    if environment {
        command.env("AIDESK_DATA_DIR", data_dir);
    } else {
        command.arg("--data-dir").arg(data_dir);
    }
    Ok(command.arg("identity").output()?)
}

#[test]
fn cli_initializes_identity_without_login_or_key_argument_and_preserves_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = identity(dir.path(), false)?;
    ensure!(
        first.status.success(),
        "identity command failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first: serde_json::Value = serde_json::from_slice(&first.stdout)?;
    let second = identity(dir.path(), true)?;
    ensure!(second.status.success());
    let second: serde_json::Value = serde_json::from_slice(&second.stdout)?;
    ensure!(first == second && first["endpoint_id"].as_str().is_some_and(|s| s.len() == 64));
    ensure!(fs::read(dir.path().join("device.key"))?.len() == 32);
    for subcommand in ["device-code", "bind-device", "heartbeat"] {
        let help = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .args([subcommand, "--help"])
            .output()?;
        ensure!(help.status.success());
        ensure!(!String::from_utf8_lossy(&help.stdout).contains("--key"));
    }
    Ok(())
}

#[test]
fn cli_reports_corrupt_identity_without_replacing_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("device.key");
    fs::write(&path, b"broken")?;
    let output = identity(dir.path(), false)?;
    ensure!(!output.status.success());
    ensure!(String::from_utf8_lossy(&output.stderr).contains("32 bytes"));
    ensure!(fs::read(path)? == b"broken");
    Ok(())
}

#[cfg(unix)]
#[test]
fn default_and_literal_home_use_the_same_identity() -> Result<()> {
    let home = tempfile::tempdir()?;
    let run = |env: Option<&str>, args: &[&str]| -> Result<serde_json::Value> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"));
        cmd.current_dir(home.path())
            .env("HOME", home.path())
            .env_remove("AIDESK_DATA_DIR");
        if let Some(value) = env {
            cmd.env("AIDESK_DATA_DIR", value);
        }
        let out = cmd.args(args).arg("identity").output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let default = run(None, &[])?;
    ensure!(
        default["key_path"]
            == home
                .path()
                .join(".aidesk/aidesk/device.key")
                .to_str()
                .unwrap()
    );
    ensure!(run(Some("~/.aidesk/aidesk"), &[])? == default);
    ensure!(run(Some("~/other"), &["--data-dir", "~/.aidesk/aidesk"])? == default);
    ensure!(run(Some("~/another host"), &[])? != default);
    ensure!(home.path().join("another host/device.key").is_file());
    ensure!(!home.path().join("~").exists());
    Ok(())
}
