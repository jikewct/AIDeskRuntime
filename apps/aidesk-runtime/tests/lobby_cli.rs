use anyhow::{Result, ensure};
use std::process::Command;

#[test]
fn lobby_is_a_public_command_without_exposing_internal_commands() -> Result<()> {
    let binary = env!("CARGO_BIN_EXE_aidesk-runtime");
    let output = Command::new(binary).args(["lobby", "--help"]).output()?;
    ensure!(output.status.success());
    let help = Command::new(binary).arg("--help").output()?;
    let help = String::from_utf8(help.stdout)?;
    ensure!(help.contains("lobby") && !help.contains("__rc-view") && !help.contains("__rc-shell"));
    Ok(())
}

#[cfg(not(feature = "desktop"))]
#[test]
fn headless_lobby_explains_build_requirement_without_initializing_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
        .arg("--data-dir")
        .arg(dir.path())
        .arg("lobby")
        .output()?;
    ensure!(!output.status.success());
    ensure!(String::from_utf8_lossy(&output.stderr).contains("lobby requires a desktop build"));
    ensure!(!dir.path().join("device.key").exists());
    Ok(())
}

#[cfg(feature = "desktop")]
#[test]
fn lobby_requires_a_running_host_and_never_repairs_stale_descriptors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("missing");
    let launch = || {
        Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .arg("--data-dir")
            .arg(&data)
            .arg("lobby")
            .output()
    };
    let output = launch()?;
    ensure!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains("adrt host")
    );
    ensure!(!data.exists());
    std::fs::create_dir(&data)?;
    let descriptor = data.join("node-ipc.json");
    std::fs::write(&descriptor, "stale")?;
    ensure!(!launch()?.status.success());
    ensure!(std::fs::read(&descriptor)? == b"stale");
    ensure!(!data.join("device.key").exists());
    Ok(())
}
