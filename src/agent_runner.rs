use std::process::{Output, Stdio};

use anyhow::Result;
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;
use tracing::{error, info, warn};

use crate::{
    config::Config,
    github_client::{GitHubClient, IssueId, IssueStatus},
};

#[derive(Default, Deserialize)]
struct ClaudeOutput {
    result: Option<String>,
    errors: Option<Vec<String>>,
    num_turns: Option<u64>,
    total_cost_usd: Option<f64>,
    permission_denials: Option<Vec<Value>>,
    safety_stops: Option<u64>,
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

        let result = match self.run_claude().await {
            Ok(output) => check_output(self.id, &output),
            Err(error) => {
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

    async fn run_claude(&self) -> Result<Output> {
        let token = self.client.create_access_token().await?;
        let git_config = [
            ("user.name", self.client.bot.name.as_str()),
            ("user.email", self.client.bot.email.as_str()),
            // Clears the local user's helpers, which would otherwise be used first
            ("credential.helper", ""),
            ("credential.helper", "!gh auth git-credential"),
        ];

        let output = Command::new("claude")
            .args(["-p", "--permission-mode", "auto"])
            .args(["--output-format", "json"])
            .arg("-w")
            .arg(format!("issue-{}", self.id))
            .arg("-c")
            .arg("--")
            .arg(self.prompt())
            .env("GH_TOKEN", token.expose_secret())
            .env("GIT_CONFIG_COUNT", git_config.len().to_string())
            .envs(git_config.iter().enumerate().flat_map(|(i, (key, value))| {
                [
                    (format!("GIT_CONFIG_KEY_{i}"), *key),
                    (format!("GIT_CONFIG_VALUE_{i}"), *value),
                ]
            }))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?
            .wait_with_output()
            .await?;
        Ok(output)
    }

    fn prompt(&self) -> String {
        let mut prompt = format!(
            "Work on issue #{} of https://github.com/{}. The assignee is {}.\n\n",
            self.id, self.client.repo, self.config.assignee
        );

        prompt.push_str(match self.status {
            IssueStatus::Todo => {
                "Read the title, description and comments of the issue and do the work. \
                If there is existing work, continue from it."
            }
            IssueStatus::InProgress => "The work on the issue was interrupted. Resume it.",
            IssueStatus::InReview => "Read the review comments on the PR and address them.",
            _ => unreachable!("not executable"),
        });

        prompt.push_str(
            "\n\n\
            Follow these steps in this order:\n\
            1. If there is already an open PR, use it, and convert it back to a draft if it is not one. \
            Otherwise, open a draft PR linked to the issue as soon as there is something to commit.\n\
            2. Finish the work and push it.\n\
            3. Request a review from the assignee, even if they have already reviewed the PR.\n\
            4. Mark the PR as ready for review.",
        );

        prompt.push_str(
            "\n\n\
            Do not change the status of the issue, with one exception: if you need a human \
            (e.g. the instructions are ambiguous or you lack a permission), comment the reason on the issue, \
            set its status to `Backlog` and exit.",
        );

        prompt
    }
}

fn check_output(id: IssueId, output: &Output) -> Result<(), String> {
    let ClaudeOutput {
        result,
        errors,
        num_turns: turns,
        total_cost_usd: total_cost,
        permission_denials,
        safety_stops,
    } = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let permission_denials = permission_denials.map(|denials| denials.len());

    if output.status.success() {
        info!(issue = %id, turns, total_cost, permission_denials, safety_stops, "agent finished");
        return Ok(());
    }

    let reason = result
        .or_else(|| errors.map(|errors| errors.join("\n")))
        .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).into_owned());
    warn!(issue = %id, reason, turns, total_cost, permission_denials, safety_stops, "agent failed");
    Err(reason)
}
