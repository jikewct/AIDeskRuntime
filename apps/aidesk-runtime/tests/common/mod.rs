use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore};
use anyhow::Result;
use std::{fs, path::Path, sync::Arc};

pub async fn service(path: &Path) -> Result<DeviceService> {
    fs::create_dir_all(path)?;
    fs::write(
        path.join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let mut config = ClientConfig::new("http://127.0.0.1:9");
    config.use_proxy_env = false;
    Ok(DeviceService::with_data_dir(
        AuthClient::new(config)?,
        Arc::new(MemorySessionStore::default()),
        path,
    )
    .await?)
}
