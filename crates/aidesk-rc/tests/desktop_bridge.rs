#![cfg(feature = "desktop")]

use aidesk_rc::desktop_bridge::{self, DesktopHost, EndpointId};
use anyhow::Result;
use std::{
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

struct FakeDesktop(Arc<Mutex<Vec<String>>>);
impl DesktopHost for FakeDesktop {
    fn viewer_command(&self, arguments: &[String]) -> Result<Command> {
        self.0.lock().unwrap().extend_from_slice(arguments);
        let mut command = Command::new("not-launched");
        command.args(arguments);
        Ok(command)
    }
    fn open_terminal(&self, key: &Path, target: EndpointId) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}:{target}", key.display()));
        Ok(())
    }
}

#[test]
fn injected_desktop_owns_launch_policy_without_spawning_or_creating_a_node() -> Result<()> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    desktop_bridge::install(Arc::new(FakeDesktop(calls.clone())))?;
    let args = vec!["view".into(), "literal ; name".into()];
    let command = desktop_bridge::viewer_command(&args)?;
    assert_eq!(command.get_program(), "not-launched");
    assert_eq!(*calls.lock().unwrap(), args);
    let target: EndpointId = rc_ident::SecretKey::generate().public();
    desktop_bridge::open_terminal(Path::new("data with spaces/device.key"), target)?;
    assert!(calls.lock().unwrap()[2].contains("data with spaces"));
    assert!(desktop_bridge::install(Arc::new(FakeDesktop(calls))).is_err());
    Ok(())
}
