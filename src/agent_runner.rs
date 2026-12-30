use std::{
    path::PathBuf,
    process::{Output, Stdio},
};

use anyhow::{Result, ensure};
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;
use tracing::{error, info, warn};

use crate::{
    config::{Agent, Config},
    github_client::{GitHubClient, IssueId, IssueStatus},
};

#[derive(Default, Deserialize)]
struct ClaudeOutput {
    result: Option<String>,
    errors: Option<Vec<String>>,
    num_turns: Option<u64>,
    total_cost_usd: Option<f64>,
    permission_denials: Option<Vec<Value>>,
}

impl Agent {
    fn command(self) -> Command {
        match self {
            Self::Claude => {
                let mut command = Command::new("claude");
                command
                    .args(["-p", "--permission-mode", "auto", "-c"])
                    .args(["--output-format", "json"]);
                command
            }
            Self::Codex => {
                let mut command = Command::new("codex");
                command.args(["exec", "--approve-for-me", "resume", "--last", "--json"]);
                command
            }
        }
    }
}

pub struct AgentRunner {
    config: &'static Config,
    client: &'static GitHubClient,
    id: IssueId,
    status: IssueStatus,
}

impl AgentRunner {
    pub fn new(
        config: &'static Config,
        client: &'static GitHubClient,
        id: IssueId,
        status: IssueStatus,
    ) -> Self {
        Self {
            config,
            client,
            id,
            status,
        }
    }

    pub async fn run(self) -> IssueId {
        info!(issue = %self.id, status = ?self.status, "agent started");

        let result = match (self.config.agent, self.run_agent().await) {
            (Agent::Claude, Ok(output)) => check_claude_output(self.id, &output),
            (Agent::Codex, Ok(output)) => check_codex_output(self.id, &output),
            (_, Err(error)) => {
                let reason = format!("{error:#}");
                warn!(issue = %self.id, reason, "agent failed");
                Err(reason)
            }
        };
        if let Err(reason) = result {
            self.report_failure(&reason).await;
        }

        self.id
    }

    async fn run_agent(&self) -> Result<Output> {
        let env = self.prepare_env().await?;
        let worktree = self.prepare_worktree(&env).await?;

        let mut command = self.config.agent.command();
        if let Some(model) = &self.config.model {
            command.args(["--model", model]);
        }
        let output = command
            .arg("--")
            .arg(self.prompt())
            .current_dir(worktree)
            .envs(env)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await?;
        Ok(output)
    }

    /// Environment variables that make `git` and `gh` act as the GitHub App
    async fn prepare_env(&self) -> Result<Vec<(String, String)>> {
        let token = self.client.create_access_token().await?;
        let git_config = [
            ("user.name", self.client.bot.name.as_str()),
            ("user.email", self.client.bot.email.as_str()),
            // Clears the local user's helpers, which would otherwise be used first
            ("credential.helper", ""),
            ("credential.helper", "!gh auth git-credential"),
        ];

        let mut env = vec![
            ("GH_TOKEN".to_owned(), token.expose_secret().to_owned()),
            ("GIT_CONFIG_COUNT".to_owned(), git_config.len().to_string()),
        ];
        for (i, (key, value)) in git_config.into_iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{i}"), key.to_owned()));
            env.push((format!("GIT_CONFIG_VALUE_{i}"), value.to_owned()));
        }
        Ok(env)
    }

    /// Returns the path to the worktree of the issue, creating it if needed
    async fn prepare_worktree(&self, env: &[(String, String)]) -> Result<PathBuf> {
        let branch = format!("issue-{}", self.id);
        let path = self.config.worktree_dir.join(&branch);
        if path.try_exists()? {
            return Ok(path);
        }

        // Creates the branch from the latest default branch
        let refspec = format!("HEAD:refs/heads/{branch}");
        for command in [
            Command::new("git").args(["fetch", "--no-write-fetch-head", "origin", &refspec]),
            Command::new("git")
                .args(["worktree", "add"])
                .arg(&path)
                .arg(&branch),
        ] {
            let output = command
                .envs(env.iter().cloned())
                .stdin(Stdio::null())
                .output()
                .await?;
            ensure!(
                output.status.success(),
                "failed to create the worktree: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(path)
    }

    fn prompt(&self) -> String {
        let task = match self.status {
            IssueStatus::Todo => {
                "Read the title, description and comments of the issue and do the work. \
                If there is existing work, continue from it."
            }
            IssueStatus::InProgress => {
                "Review the issue, existing changes and any linked PR, then resume the work."
            }
            IssueStatus::InReview => "Read the review comments on the PR and address them.",
            _ => unreachable!("not executable"),
        };

        format!(
            "Work on issue #{}. The assignee is {}.\n\
            The current directory is a dedicated Git worktree for this issue. \
            Do all repository work in this worktree.\n\n\
            {task}\n\n\
            Follow these steps in this order:\n\
            1. If an open PR is linked to this issue, use it and convert it to a draft if needed. \
            Otherwise, open a draft PR linked to the issue as soon as there is something to commit.\n\
            2. Finish the work and push it.\n\
            3. Request a review from the assignee, even if they have already reviewed the PR.\n\
            4. Mark the PR as ready for review.\n\n\
            Before requesting a re-review, reply briefly to each review comment, in its thread if it has one or in a PR comment otherwise. \
            Leave threads unresolved, and edit the PR description only if it is no longer accurate.\n\n\
            Do not change the status of the issue, with one exception: if you need a human \
            (e.g. the instructions are ambiguous or you lack a permission), comment the reason on the issue, \
            set its status to `Backlog` and exit.",
            self.id, self.config.assignee
        )
    }

    async fn report_failure(&self, reason: &str) {
        let id = self.id;
        let body = format!("The agent failed:\n\n{reason}");
        if let Err(error) = self.client.create_comment(id, &body).await {
            error!(issue = %id, error = %format_args!("{error:#}"), "failed to comment");
        }
        if let Err(error) = self
            .client
            .update_issue_status(id, IssueStatus::Backlog)
            .await
        {
            error!(issue = %id, error = %format_args!("{error:#}"), "failed to update the status");
        }
    }
}

fn check_claude_output(id: IssueId, output: &Output) -> Result<(), String> {
    let ClaudeOutput {
        result,
        errors,
        num_turns: turns,
        total_cost_usd: total_cost,
        permission_denials,
    } = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let permission_denials = permission_denials.map(|denials| denials.len());

    if output.status.success() {
        info!(issue = %id, turns, total_cost, permission_denials, "agent finished");
        return Ok(());
    }

    let reason = result
        .or_else(|| errors.map(|errors| errors.join("\n")))
        .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).into_owned());
    warn!(issue = %id, reason, turns, total_cost, permission_denials, "agent failed");
    Err(reason)
}

fn check_codex_output(id: IssueId, output: &Output) -> Result<(), String> {
    let mut input_tokens = None;
    let mut output_tokens = None;
    let mut reason = None;
    for line in output.stdout.split(|&b| b == b'\n') {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match event["type"].as_str() {
            Some("turn.completed") => {
                input_tokens = event["usage"]["input_tokens"].as_u64();
                output_tokens = event["usage"]["output_tokens"].as_u64();
            }
            Some("turn.failed") => reason = event["error"]["message"].as_str().map(str::to_owned),
            Some("error") => reason = event["message"].as_str().map(str::to_owned),
            _ => {}
        }
    }

    if output.status.success() {
        info!(issue = %id, input_tokens, output_tokens, "agent finished");
        return Ok(());
    }

    let reason = reason.unwrap_or_else(|| format!("codex exited with {}", output.status));
    warn!(issue = %id, reason, input_tokens, output_tokens, "agent failed");
    Err(reason)
}
