use std::{
    collections::{HashSet, VecDeque},
    time::Duration,
};

use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinSet;
use tracing::error;

use crate::{
    agent_runner::AgentRunner,
    config::Config,
    github_client::{GitHubClient, IssueId, IssueStatus},
};

const EXECUTABLE_ISSUES_QUERY: &str = include_str!("executable_issues.graphql");

#[derive(Deserialize)]
struct Data {
    repository: RepositoryData,
}

#[derive(Deserialize)]
struct RepositoryData {
    issues: IssueConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueConnection {
    page_info: PageInfo,
    nodes: Vec<Issue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    number: IssueId,
    status: Option<Status>,
    blocked_by: Nodes<Blocker>,
    timeline_items: Nodes<AssignedEvent>,
    closed_by_pull_requests_references: Nodes<PullRequest>,
}

#[derive(Deserialize)]
struct Status {
    name: IssueStatus,
}

#[derive(Deserialize)]
struct Blocker {
    state: State,
}

#[derive(Deserialize)]
struct AssignedEvent {
    actor: Option<User>,
    assignee: Option<User>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequest {
    state: State,
    reviews: Nodes<Review>,
    review_requests: Nodes<ReviewRequest>,
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum State {
    Open,
    Closed,
    Merged,
}

#[derive(Deserialize)]
struct Review {
    state: ReviewState,
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ReviewState {
    Approved,
    ChangesRequested,
    Dismissed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequest {
    requested_reviewer: Option<User>,
}

#[derive(Deserialize)]
struct User {
    login: Option<String>,
}

impl Issue {
    fn executable_status(&self, assignee: &str) -> Option<IssueStatus> {
        if !self.is_self_assigned(assignee) {
            return None;
        }

        let status = self.status.as_ref()?.name;
        let executable = match status {
            IssueStatus::Draft | IssueStatus::Backlog => false,
            IssueStatus::Todo => self
                .blocked_by
                .nodes
                .iter()
                .all(|blocker| blocker.state != State::Open),
            IssueStatus::InProgress => true,
            IssueStatus::InReview => self
                .closed_by_pull_requests_references
                .nodes
                .iter()
                .find(|pr| pr.state == State::Open)
                .is_some_and(|pr| pr.is_awaiting_changes(assignee)),
            _ => unreachable!("closed status on an open issue"),
        };
        executable.then_some(status)
    }

    fn is_self_assigned(&self, assignee: &str) -> bool {
        self.timeline_items.nodes.last().is_some_and(|event| {
            [&event.actor, &event.assignee]
                .into_iter()
                .all(|user| user.as_ref().and_then(|user| user.login.as_deref()) == Some(assignee))
        })
    }
}

impl PullRequest {
    fn is_awaiting_changes(&self, assignee: &str) -> bool {
        let review_requested = self
            .review_requests
            .nodes
            .iter()
            .filter_map(|request| request.requested_reviewer.as_ref()?.login.as_deref())
            .any(|login| login == assignee);
        let changes_requested = self
            .reviews
            .nodes
            .last()
            .is_some_and(|review| review.state == ReviewState::ChangesRequested);
        !review_requested && changes_requested
    }
}

pub struct Scheduler {
    config: &'static Config,
    client: &'static GitHubClient,
    run_queue: VecDeque<(IssueId, IssueStatus)>,
    running: HashSet<IssueId>,
    runners: JoinSet<IssueId>,
}

impl Scheduler {
    pub fn new(config: &'static Config, client: &'static GitHubClient) -> Self {
        Self {
            config,
            client,
            run_queue: VecDeque::new(),
            running: HashSet::new(),
            runners: JoinSet::new(),
        }
    }

    pub async fn run(mut self) {
        let mut interval =
            tokio::time::interval(Duration::from_secs(self.config.poll_interval.get()));

        loop {
            tokio::select! {
                // Do not fetch in a separate task: if an issue is removed from `running` during a
                // fetch, the outdated result could queue it again
                _ = interval.tick() => match self.fetch_executable_issues().await {
                    Ok(executable_issues) => self.add_to_run_queue(executable_issues),
                    Err(error) => {
                        error!(error = %format_args!("{error:#}"), "failed to fetch issues");
                    }
                },
                Some(result) = self.runners.join_next() => {
                    let id = result.expect("agent runner panicked");
                    self.running.remove(&id);
                }
            }

            while self.running.len() < self.config.max_parallel.get() {
                let Some((id, status)) = self.run_queue.pop_front() else {
                    break;
                };
                self.running.insert(id);
                self.runners
                    .spawn(AgentRunner::new(self.config, self.client, id, status).run());
            }
        }
    }

    async fn fetch_executable_issues(&self) -> Result<Vec<(IssueId, IssueStatus)>> {
        let assignee = &self.config.assignee;
        let mut executable_issues = Vec::new();
        let mut cursor = None;

        loop {
            let data: Data = self
                .client
                .graphql(
                    EXECUTABLE_ISSUES_QUERY,
                    json!({ "assignee": assignee, "cursor": cursor }),
                )
                .await?;
            let issues = data.repository.issues;

            executable_issues.extend(
                issues
                    .nodes
                    .iter()
                    .filter_map(|issue| Some((issue.number, issue.executable_status(assignee)?))),
            );

            if !issues.page_info.has_next_page {
                return Ok(executable_issues);
            }
            cursor = issues.page_info.end_cursor;
        }
    }

    fn add_to_run_queue(&mut self, executable_issues: Vec<(IssueId, IssueStatus)>) {
        for (id, status) in executable_issues {
            if self.run_queue.iter().any(|(queued, _)| *queued == id) || self.running.contains(&id)
            {
                continue;
            }
            match status {
                IssueStatus::InProgress | IssueStatus::InReview => {
                    self.run_queue.push_front((id, status));
                }
                IssueStatus::Todo => self.run_queue.push_back((id, status)),
                _ => unreachable!("not executable"),
            }
        }
    }
}
