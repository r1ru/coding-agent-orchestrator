use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
};

/// Polls a GitHub repository for Task issues that you assigned to yourself and runs Claude Code on
/// the ones that are ready
#[derive(Debug, clap::Parser)]
pub struct Config {
    /// GitHub App ID
    #[arg(long)]
    pub app_id: u64,

    /// GitHub App installation ID
    #[arg(long)]
    pub installation_id: u64,

    /// Path to the private key (PEM) of the GitHub App
    #[arg(long)]
    pub private_key_path: PathBuf,

    /// Maximum number of agents running in parallel
    #[arg(long)]
    pub max_parallel: NonZeroUsize,

    /// Interval between fetches of executable issues, in seconds
    #[arg(long)]
    pub poll_interval: NonZeroU64,

    /// GitHub username of the assignee
    #[arg(long)]
    pub assignee: String,

    /// Directory in which the worktrees of the issues are created
    #[arg(long)]
    pub worktree_dir: PathBuf,

    /// Model used by Claude Code (an alias or a full name). If omitted, Claude Code chooses it
    #[arg(long)]
    pub model: Option<String>,
}
