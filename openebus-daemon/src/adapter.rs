//! Opening the adapter connection.

use std::time::Duration;

use anyhow::{Result, bail};
use openebus::{Adapter, Client, Event};

use crate::config::AdapterConfig;

pub async fn connect(config: &AdapterConfig) -> Result<Box<dyn Adapter>> {
    Ok(match config {
        AdapterConfig::Openebus { url } => Box::new(Client::connect(url).await?),
    })
}

/// Connects and waits until the bus is seen working.
pub async fn connect_ready(config: &AdapterConfig) -> Result<Box<dyn Adapter>> {
    let mut adapter = connect(config).await?;
    log::info!("connected: {}", adapter.describe());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, adapter.next_event()).await {
            Ok(Ok(Event::Telegram(_))) => return Ok(adapter),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => bail!("no telegrams on the bus"),
        }
    }
}
