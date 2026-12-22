use std::{path::PathBuf, time::Duration};

use silt_client::{Client, Endpoint};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let home = PathBuf::from(args.next().ok_or("expected SILT_HOME and thread ID")?);
    let thread = args.next().ok_or("expected thread ID")?.into_string().map_err(|_| "invalid thread ID")?;
    let client = Client::connect(Endpoint::Home(home), Duration::from_secs(10)).await?;
    let (mut events, mut status) = client.observe(&thread).await?;
    loop {
        println!(
            "{} {:?}, {} queued, waiting_on_owner={}, settled={}",
            status.thread, status.state, status.queued, status.waiting_on_owner, status.settled
        );
        if status.waiting_on_owner || status.settled || !status.running {
            return Ok(());
        }
        let event = events.next().await?;
        if event.thread.as_deref() == Some(&thread) || event.event == "threads" {
            status = client.status(&thread).await?;
        }
    }
}
