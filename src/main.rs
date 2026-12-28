mod agent_runner;
mod config;
mod github_client;
mod scheduler;

use anyhow::{Context, Result};
use clap::Parser;
use tracing::info;

use crate::{config::Config, github_client::GitHubClient, scheduler::Scheduler};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let config: &'static Config = Box::leak(Box::new(Config::parse()));
    let client: &'static GitHubClient = Box::leak(Box::new(GitHubClient::new(config).await?));

    info!(repository = %client.repo, assignee = %config.assignee, "orchestrator started");

    tokio::spawn(Scheduler::new(config, client).run())
        .await
        .context("scheduler failed")
}
