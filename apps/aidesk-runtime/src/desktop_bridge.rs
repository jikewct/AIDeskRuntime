//! Desktop-side launch policy. Local Runtime never launches these windows.
use aidesk_rc::desktop_bridge::{DesktopHost, EndpointId};
use anyhow::Result;
use std::{path::Path, process::Command, sync::Arc};

pub(crate) fn install() -> Result<()> {
    aidesk_rc::desktop_bridge::install(Arc::new(RuntimeDesktop))
}

struct RuntimeDesktop;
impl DesktopHost for RuntimeDesktop {
    fn session_event(&self, event: aidesk_rc::desktop_bridge::SessionEvent) {
        eprintln!("Desktop session {}: {:?}", event.target, event.phase);
    }
    fn viewer_command(&self, arguments: &[String]) -> Result<Command> {
        anyhow::ensure!(
            arguments.first().is_some_and(|a| a == "view"),
            "invalid viewer launch request"
        );
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("__rc-view").args(&arguments[1..]);
        Ok(command)
    }
    fn open_terminal(&self, key: &Path, id: EndpointId) -> Result<()> {
        launch_terminal(key, id)
    }
}

fn launch_terminal(key: &Path, id: EndpointId) -> Result<()> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe()?;
    let args = [
        std::ffi::OsString::from("__rc-shell"),
        "--key".into(),
        key.as_os_str().to_owned(),
        id.to_string().into(),
    ];
    #[cfg(target_os = "macos")]
    {
        let quote =
            |s: &std::ffi::OsStr| format!("'{}'", s.to_string_lossy().replace('\'', "'\\''"));
        let command = std::iter::once(exe.as_os_str())
            .chain(args.iter().map(|arg| arg.as_os_str()))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "tell application \"Terminal\"\nactivate\ndo script \"exec {}\"\nend tell",
            command.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let mut child = Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::spawn(move || {
            if let Err(error) = child.wait() {
                eprintln!("terminal launcher: {error}");
            }
        });
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if Command::new("wt.exe")
            .args(["-w", "new", "new-tab", "--title", "AIDesk terminal"])
            .arg(&exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        // A new console gives the shell interactive stdin/stdout. Do not use
        // `cmd start`: its title parsing can treat AIDesk as the executable,
        // and an extra command shell would reinterpret paths and arguments.
        let mut child = Command::new(&exe)
            .args(&args)
            .creation_flags(0x10)
            .spawn()?;
        std::thread::spawn(move || {
            if let Err(error) = child.wait() {
                eprintln!("terminal launcher: {error}");
            }
        });
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        for (terminal, flag) in [
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
            ("xfce4-terminal", "-x"),
            ("kitty", "--"),
            ("alacritty", "-e"),
            ("xterm", "-e"),
        ] {
            if let Ok(mut child) = Command::new(terminal)
                .arg(flag)
                .arg(&exe)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                std::thread::spawn(move || {
                    if let Err(error) = child.wait() {
                        eprintln!("terminal launcher: {error}");
                    }
                });
                return Ok(());
            }
        }
        anyhow::bail!("No supported terminal emulator found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewer_launch_keeps_arguments_literal_and_rejects_other_commands() -> Result<()> {
        let arguments = vec![
            "view".into(),
            "01".repeat(32),
            "--name".into(),
            "Desk ; $(literal)".into(),
            "--key".into(),
            "C:/data with spaces/device.key".into(),
            "--proof-stdin".into(),
        ];
        let command = RuntimeDesktop.viewer_command(&arguments)?;
        let actual: Vec<_> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(actual[0], "__rc-view");
        assert_eq!(actual[1..], arguments[1..]);
        assert!(RuntimeDesktop.viewer_command(&[]).is_err());
        assert!(RuntimeDesktop.viewer_command(&["shell".into()]).is_err());
        Ok(())
    }
}
