use anyhow::{Result, ensure};
use std::process::Command;

#[test]
fn terminal_commands_report_input_and_missing_host_errors_without_login() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (arguments, message) in [
        (vec!["exec", "123", "true"], "10 digits"),
        (vec!["shell", "123"], "10 digits"),
        (vec!["exec", "0123456789"], "provide a command"),
        (vec!["exec", "0123456789", "true"], "adrt host"),
        (vec!["shell", "0123456789"], "adrt host"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .args(["--server", "http://127.0.0.1:9", "--no-proxy", "--data-dir"])
            .arg(dir.path())
            .args(arguments)
            .output()?;
        ensure!(output.status.code() == Some(255));
        ensure!(String::from_utf8_lossy(&output.stderr).contains(message));
        ensure!(output.stdout.is_empty());
    }
    Ok(())
}
