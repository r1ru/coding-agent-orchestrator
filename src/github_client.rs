use std::fmt;

use anyhow::{Context, Result, ensure};
use jiff::SignedDuration;
use octocrab::{Octocrab, models::InstallationId};
use secrecy::SecretString;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::config::Config;

/// Issue number (not the GraphQL node ID or the REST `id`)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct IssueId(pub u64);

impl fmt::Display for IssueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IssueStatus {
    Draft,
    Backlog,
    Todo,
    #[serde(rename = "In progress")]
    InProgress,
    #[serde(rename = "In review")]
    InReview,
    Done,
    #[serde(rename = "Not planned")]
    NotPlanned,
    Duplicate,
}

pub struct Repository {
    pub owner: String,
    pub name: String,
}

impl fmt::Display for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

pub struct Bot {
    pub name: String,
    pub email: String,
}

pub struct GitHubClient {
    crab: Octocrab,
    pub repo: Repository,
    pub bot: Bot,
}

impl Repository {
    async fn from_origin() -> Result<Self> {
        let output = Command::new("git")
            .args(["remote", "get-url", "origin"])
            .output()
            .await
            .context("failed to run git")?;
        ensure!(
            output.status.success(),
            "failed to get the URL of origin: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );

        let url = String::from_utf8(output.stdout)?;
        let url = url.trim();
        let (owner, name) = url
            .strip_prefix("https://")
            .and_then(|url| url.split_once('/'))
            .and_then(|(_host, path)| path.split_once('/'))
            .with_context(|| format!("origin is not an HTTPS URL of a repository: {url}"))?;
        Ok(Self {
            owner: owner.to_owned(),
            name: name.strip_suffix(".git").unwrap_or(name).to_owned(),
        })
    }
}

impl GitHubClient {
    pub async fn new(config: &Config) -> Result<Self> {
        #[derive(Deserialize)]
        struct Installation {
            id: InstallationId,
            app_slug: String,
            permissions: Value,
        }

        #[derive(Deserialize)]
        struct User {
            id: u64,
        }

        let repo = Repository::from_origin().await?;

        let private_key =
            std::fs::read(&config.private_key_path).context("failed to read the private key")?;
        let app_crab = Octocrab::builder()
            .app_from_rsa_pem(config.app_id.into(), private_key)?
            .build()?;
        let installation: Installation = app_crab
            .get(format!("/repos/{repo}/installation"), None::<&()>)
            .await
            .with_context(|| format!("failed to get the GitHub App installation for {repo}"))?;
        for permission in ["contents", "issues", "pull_requests"] {
            ensure!(
                installation.permissions[permission] == "write",
                "GitHub App requires write access to {permission} on {repo}"
            );
        }

        let crab = app_crab.installation(installation.id)?;
        let slug = installation.app_slug;
        let name = format!("{slug}[bot]");
        let user: User = crab
            .get(format!("/users/{slug}%5Bbot%5D"), None::<&()>)
            .await
            .context("failed to get the user of the bot")?;
        let bot = Bot {
            email: format!("{}+{name}@users.noreply.github.com", user.id),
            name,
        };

        let assignee = &config.assignee;
        ensure!(
            crab.issues(&repo.owner, &repo.name)
                .check_assignee(assignee)
                .await
                .context("failed to check the assignee")?,
            "issues of {repo} cannot be assigned to {assignee} (the username is case-sensitive)"
        );

        Ok(Self { crab, repo, bot })
    }

    pub async fn graphql<T: DeserializeOwned>(
        &self,
        query: &str,
        mut variables: Value,
    ) -> Result<T> {
        variables["owner"] = json!(self.repo.owner);
        variables["name"] = json!(self.repo.name);
        Ok(self
            .crab
            .graphql(&json!({ "query": query, "variables": variables }))
            .await?)
    }

    pub async fn create_comment(&self, id: IssueId, body: &str) -> Result<()> {
        self.crab
            .issues(&self.repo.owner, &self.repo.name)
            .create_comment(id.0, body)
            .await?;
        Ok(())
    }

    pub async fn update_issue_status(&self, id: IssueId, status: IssueStatus) -> Result<()> {
        self.crab
            .patch::<Value, _, _>(
                format!("/repos/{}/issues/{id}", self.repo),
                Some(&json!({ "status": status })),
            )
            .await?;
        Ok(())
    }

    pub async fn create_access_token(&self) -> Result<SecretString> {
        // No cached token is valid for this long, so a new one is always issued
        Ok(self
            .crab
            .installation_token_with_buffer(SignedDuration::MAX)
            .await?)
    }
}
