# Coding Agent Orchestrator Specification

## 1. Overview

A Rust program that watches the issues of a GitHub repository and runs Claude Code (`claude`) on those that are ready. Progress is tracked with GitHub [issue statuses](https://blog.github.com/changelog/2026-11-23-issue-statuses-and-repository-boards-are-in-public-preview/).

It assumes a human-in-the-loop workflow: agents do the work, and humans review, approve and merge it. Letting agents merge would require mature CI, which is hard to have from the start.

### Principles

> **Laziness**: The quality that makes you go to great effort to reduce overall energy expenditure.
>
> — Larry Wall, on the first of the [three great virtues of a programmer](https://threevirtues.dev/): Laziness, Impatience and Hubris

- Keep the implementation as small as possible. Rely on existing crates and on the features of `claude`.
- Do not add handling for cases that this document assumes away (section 3) or leaves out (section 10).

### Workflow of an issue

GitHub changes the status automatically in these steps.

1. The assignee assigns an issue of type `Task` to themselves. The status becomes `Todo`.
2. The orchestrator starts an agent, which works in its own worktree and opens a draft PR linked to the issue. The status becomes `In progress`.
3. When the work is done, the agent requests a review from the assignee and then marks the PR as ready for review. The status becomes `In review`.
4. The assignee reviews the PR. On "Request changes", the orchestrator starts the agent again, which converts the PR back to a draft, addresses the review, requests a re-review and marks the PR as ready again.
5. The assignee approves and merges the PR, which closes the issue. The status becomes `Done`.

If the agent cannot proceed without a human, it comments the reason on the issue and sets the status to `Backlog`. The orchestrator does the same if `claude` fails. The issue is picked up again once a human moves it back to `Todo`.

## 2. Definitions

- **Assignee**: the GitHub user whose username is given in the configuration.
- **Blocked**: at least one issue in the `blocked by` list of the issue is open.
- **Awaiting changes**: a PR that meets all of the following:
    - It is open.
    - The latest review by the assignee, ignoring `COMMENTED` reviews, is `CHANGES_REQUESTED`.
    - No review is currently requested from the assignee (i.e. the PR is not waiting for a re-review).
- **Self-assigned**: an issue that is assigned to the assignee and was last assigned to them by themselves, not by another user or a bot.
- **Executable**: an open issue that has the type `Task`, is self-assigned and meets one of the following:
    - Its status is `Todo` and it is not blocked.
    - Its status is `In progress`.
    - Its status is `In review` and the open PR linked to it is awaiting changes.

The latest review stays `CHANGES_REQUESTED` until the assignee reviews again, even after a fix is pushed. The last condition of "awaiting changes" keeps the agent from being started again while a re-review is pending.

## 3. Assumptions

Repository:

- Everyone who can write issues, PRs and comments in it is trusted. A private repository is strongly recommended, since anyone can usually write them in a public one. Agents follow what they read there, without a sandbox or protection against prompt injection (section 10).
- Issue statuses, the issue type `Task` and draft PRs are available in it. For private repositories, draft PRs depend on the GitHub plan.
- The GitHub App is installed on it with at least read/write access to pull requests, issues and contents, and its private key has been generated.

Environment:

- The repository is already cloned, and the orchestrator is started from the cloned directory.
- `origin` is an HTTPS URL and points to the repository that holds the issues.
- `claude`, `git` and `gh` are installed, and `claude` is authenticated.
- At most one orchestrator runs per repository and assignee.

Issues and PRs:

- An issue is assigned to only one user.
- An issue has at most one open PR linked to it. If a closed issue is reopened, a new PR is created.

Behavior of humans and agents:

- Humans do not modify an issue directly (e.g. its type, assignee, status or blockers) while it is executable.
- Humans do not withdraw a "Request changes" review.
- `claude` is capable and ethical enough to follow its instructions and act within its intended bounds. The orchestrator gives each agent the app's credentials and its own worktree, but does not enforce their use.

## 4. Architecture

| Component | Description |
|---|---|
| `Config` | Command-line arguments |
| `GitHubClient` | Thin, generic wrapper around the GitHub API |
| Scheduler | Tokio task started by `main`. Finds executable issues and starts agent runners within the concurrency limit |
| Agent runner | Tokio task started by the scheduler, one per running issue. Prepares the worktree, runs `claude` in it and handles the result |

`Config` and `GitHubClient` live until the process exits, so they are leaked and shared as `&'static`:

```rs
let config: &'static Config = Box::leak(Box::new(Config::parse()));
let client: &'static GitHubClient = Box::leak(Box::new(GitHubClient::new(config).await?));
// Start the scheduler and wait for it. Exit with an error if it panics
```

`Result` in this document is [`anyhow::Result`](https://docs.rs/anyhow/latest/anyhow/type.Result.html).

## 5. Configuration

Parsed with the derive API of [clap](https://docs.rs/clap/latest/clap/). All arguments except `--model` are required and none has a default value: everything should be explicit.

```rs
#[derive(Debug, clap::Parser)]
struct Config {
    /// GitHub App ID
    #[arg(long)]
    app_id: u64,

    /// GitHub App installation ID
    #[arg(long)]
    installation_id: u64,

    /// Path to the private key (PEM) of the GitHub App
    #[arg(long)]
    private_key_path: PathBuf,

    /// Maximum number of agents running in parallel
    #[arg(long)]
    max_parallel: NonZeroUsize,

    /// Interval between fetches of executable issues, in seconds
    #[arg(long)]
    poll_interval: NonZeroU64,

    /// GitHub username of the assignee
    #[arg(long)]
    assignee: String,

    /// Directory in which the worktrees of the issues are created
    #[arg(long)]
    worktree_dir: PathBuf,

    /// Model used by Claude Code (an alias or a full name). If omitted, Claude Code chooses it
    #[arg(long)]
    model: Option<String>,
}
```

## 6. GitHub client

Built on [octocrab](https://docs.rs/octocrab/latest/octocrab/).

```rs
/// Issue number (not the GraphQL node ID or the REST `id`)
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct IssueId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IssueStatus {
    Draft,
    Backlog,
    Todo,
    InProgress,
    InReview,
    Done,
    NotPlanned,
    Duplicate,
}

struct Repository {
    owner: String,
    name: String,
}

struct Bot {
    /// `<app slug>[bot]`
    name: String,
    /// `<user ID of the bot>+<app slug>[bot]@users.noreply.github.com`
    email: String,
}

struct GitHubClient {
    crab: Octocrab,
    repo: Repository,
    bot: Bot,
}

impl Repository {
    /// Reads the owner and name from `git remote get-url origin`
    async fn from_origin() -> Result<Self> {
        todo!()
    }
}

impl GitHubClient {
    async fn new(config: &Config) -> Result<Self> {
        todo!()
    }

    /// Sets the variables `owner` and `name` to the target repository
    async fn graphql<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<T> {
        todo!()
    }

    async fn create_comment(&self, id: IssueId, body: &str) -> Result<()> {
        todo!()
    }

    async fn update_issue_status(&self, id: IssueId, status: IssueStatus) -> Result<()> {
        todo!()
    }

    async fn create_access_token(&self) -> Result<SecretString> {
        todo!()
    }
}
```

### `GitHubClient::new`

1. Get the repository with `Repository::from_origin`.
2. Authenticate as the app with the private key. Get the app slug from `GET /app`.
3. Switch to the installation. Get the user ID of the bot from `GET /users/<app slug>[bot]`. This is not the app ID.
4. Fetch the repository once to verify authentication and access.
5. Check that issues can be assigned to the assignee with `GET /repos/{owner}/{repo}/assignees/{assignee}`. The username is case-sensitive.

If any step fails, the orchestrator exits with an error.

### Other methods

- `graphql`: use [`Octocrab::graphql`](https://docs.rs/octocrab/latest/octocrab/struct.Octocrab.html#method.graphql). GraphQL can return HTTP 200 with `errors` in the body; return `Err` in that case.
- `create_comment`: use [`IssueHandler::create_comment`](https://docs.rs/octocrab/latest/octocrab/issues/struct.IssueHandler.html#method.create_comment).
- `update_issue_status`: use [`Octocrab::patch`](https://docs.rs/octocrab/latest/octocrab/struct.Octocrab.html#method.patch) on `/repos/{owner}/{name}/issues/{id}` with the body `{"status": "<name>"}`.

The names of the statuses are `Draft`, `Backlog`, `Todo`, `In progress`, `In review`, `Done`, `Not planned` and `Duplicate`. Issue statuses are in public preview, so check the behavior described in this document against a real repository.

## 7. Scheduler

```rs
struct Scheduler {
    config: &'static Config,
    client: &'static GitHubClient,
    /// In priority order
    run_queue: VecDeque<(IssueId, IssueStatus)>,
    running: HashSet<IssueId>,
    runners: JoinSet<IssueId>,
}
```

### Invariants

- `run_queue` contains no duplicates.
- Every issue in `run_queue` is executable.
- `run_queue` and `running` are disjoint.
- `running` has at most `max_parallel` issues.

### Main loop

```rs
let mut interval = tokio::time::interval(Duration::from_secs(config.poll_interval.get()));

loop {
    tokio::select! {
        _ = interval.tick() => match fetch_executable_issues().await {
            Ok(executable_issues) => add_to_run_queue(executable_issues),
            Err(error) => error!(%error, "failed to fetch issues"),
        },
        Some(result) = runners.join_next() => {
            // A panic is a bug in the orchestrator, so do not recover
            let id = result.expect("agent runner panicked");
            running.remove(&id);
        }
    }

    while running.len() < config.max_parallel.get() {
        let Some((id, status)) = run_queue.pop_front() else {
            break;
        };
        running.insert(id);
        runners.spawn(AgentRunner::new(config, client, id, status).run());
    }
}
```

Do not fetch in a separate task: if an issue is removed from `running` during a fetch, the outdated result could queue it again.

### Fetching executable issues

`fetch_executable_issues` runs the query below, keeps the issues that are executable (section 2) and returns their IDs and statuses. The query and its response types belong to the scheduler.

```graphql
query($owner: String!, $name: String!, $assignee: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    issues(
      first: 100
      after: $cursor
      states: OPEN
      filterBy: { assignee: $assignee, type: "Task" }
      orderBy: { field: CREATED_AT, direction: ASC }
    ) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number
        # null if the issue has no status
        status { name }
        blockedBy(first: 100) {
          nodes { state }
        }
        # The latest assignment. login is missing if the assignee is not a user (e.g. a bot)
        timelineItems(last: 1, itemTypes: [ASSIGNED_EVENT]) {
          nodes {
            ... on AssignedEvent {
              actor { login }
              assignee { ... on User { login } }
            }
          }
        }
        # Linked PRs, including merged ones
        closedByPullRequestsReferences(first: 10) {
          nodes {
            state
            # The other states show whether an old CHANGES_REQUESTED has been superseded
            reviews(last: 1, author: $assignee, states: [APPROVED, CHANGES_REQUESTED, DISMISSED]) {
              nodes { state }
            }
            # login is missing for teams and bots
            reviewRequests(first: 10) {
              nodes { requestedReviewer { ... on User { login } } }
            }
          }
        }
      }
    }
  }
}
```

Repeat the query with `$cursor` set to `endCursor` while `hasNextPage` is true. It only returns open issues of type `Task` assigned to the assignee, so self-assignment and the conditions on the status are left to check:

```rs
let self_assigned = issue.last_assigned_event.is_some_and(|event| {
    event.actor == Some(&config.assignee) && event.assignee == Some(&config.assignee)
});
if !self_assigned {
    return None;
}

let executable = match issue.status {
    Some(Todo) => issue.blocked_by.iter().all(|blocker| blocker.state != Open),
    Some(InProgress) => true,
    Some(InReview) => issue
        .linked_prs
        .iter()
        .find(|pr| pr.state == Open)
        .is_some_and(|pr| {
            !pr.requested_reviewers.contains(&config.assignee)
                && pr.latest_review == Some(ChangesRequested)
        }),
    _ => false,
};
```

### Adding to the run queue

`add_to_run_queue` gives `In progress` and `In review` priority over `Todo`. Queued issues never need to be removed, because they stay executable while they wait (section 3).

```rs
for (id, status) in executable_issues {
    if run_queue.iter().any(|(queued, _)| *queued == id) || running.contains(&id) {
        continue;
    }
    match status {
        IssueStatus::InProgress | IssueStatus::InReview => run_queue.push_front((id, status)),
        IssueStatus::Todo => run_queue.push_back((id, status)),
        _ => unreachable!("not executable"),
    }
}
```

## 8. Agent runner

```rs
struct AgentRunner {
    config: &'static Config,
    client: &'static GitHubClient,
    id: IssueId,
    status: IssueStatus,
}

impl AgentRunner {
    fn new(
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

    async fn run(self) -> IssueId {
        todo!()
    }
}
```

### Preparing the environment variables

`prepare_env` returns the environment variables that make `git`, `gh` and the agent act as the GitHub App:

| Variable | Value |
|---|---|
| `GH_TOKEN` | A new access token from `create_access_token` |
| `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_<n>`, `GIT_CONFIG_VALUE_<n>` | The git configuration below |

```rs
let git_config = [
    ("user.name", client.bot.name.as_str()),
    ("user.email", client.bot.email.as_str()),
    ("credential.helper", ""),
    ("credential.helper", "!gh auth git-credential"),
];
```

- `GH_TOKEN`: authenticates `gh` and, through the credential helper, `git`. Tokens expire after one hour, so issue a new one for every run. If one expires during a run, the next run resumes the work.
- `GIT_CONFIG_*`: sets the commit author and the credential helper without touching any config file. The empty helper is required: it clears the local user's helpers, which would otherwise be used first.

### Preparing the worktree

`prepare_worktree` returns the path to the worktree of the issue, `<worktree_dir>/issue-<ID>`. Each issue has its own worktree so that agents can work in parallel. If the path exists, it is reused. Otherwise, the worktree is created with the environment variables above:

```sh
git fetch --no-write-fetch-head origin HEAD:refs/heads/issue-<ID>
git worktree add <worktree_dir>/issue-<ID> issue-<ID>
```

The first command creates the local branch `issue-<ID>` from the latest default branch of `origin`. It updates no other branch, so agent runners can run it in parallel without conflicts.

### Running `claude`

```rs
let mut command = tokio::process::Command::new("claude");
command
    .args(["-p", "--permission-mode", "auto"])
    .args(["--output-format", "json"])
    .arg("-c");
if let Some(model) = &config.model {
    command.args(["--model", model]);
}
let output = command
    .arg("--")
    .arg(&prompt)
    .current_dir(worktree)
    .envs(env)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()?
    .wait_with_output()
    .await?;
```

- `-c`: resumes the latest session of the current directory, i.e. of the worktree. It also works on the first run, when there is no session yet.
- `--permission-mode auto`: runs without permission prompts, which nobody could answer.
- `--model`: passed only if configured. Otherwise, `claude` chooses the model: a new session uses the local user's settings and a resumed one normally keeps its model. The value is not validated at startup.
- `--output-format json`: provides the reason for a failure and the fields to log.

### Handling the result

- **Success** (`claude` exited with code 0): do nothing. The agent and GitHub have already updated the issue.
- **Failure** (the token could not be issued, the worktree could not be created, or `claude` could not be started or exited with a non-zero code): comment the reason on the issue and set its status to `Backlog`. If `claude` ran, the reason is `result` or `errors` in the JSON, or stderr if there is no JSON. Otherwise, it is the error itself.

Return the `IssueId` in both cases, even if commenting or updating the status fails.

### Prompt

The prompt depends on the status of the issue:

```rs
let mut prompt = format!(
    "Work on issue #{id} of https://github.com/{owner}/{name}. The assignee is {assignee}.\n\n"
);

prompt.push_str(match status {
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
```

## 9. Logging

Use [tracing](https://docs.rs/tracing/latest/tracing/) with the default formatter of [tracing-subscriber](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/) (`tracing_subscriber::fmt::init()`). Log only these events, to the terminal:

| Level | Event | Fields |
|---|---|---|
| `INFO` | The orchestrator started | repository, assignee |
| `INFO` | An agent started | issue, status |
| `INFO` | An agent finished successfully | issue, turns, total cost, permission denials, safety stops |
| `WARN` | An agent failed (section 8) | issue, reason, and the same fields as above if there is a JSON output |
| `ERROR` | Fetching issues, commenting or updating a status failed | issue (if any), error |

The fields about a run come from the JSON output of `claude`:

- Turns: `num_turns`
- Total cost: `total_cost_usd`. Accumulates over all runs of the session, so it is roughly the cost of the issue so far
- Permission denials: the length of `permission_denials`
- Safety stops: `safety_stops`

## 10. Out of scope

These were considered and deliberately left out. Do not implement them.

- Sandboxing agents. They run with the permissions of the local user, limited only by the `auto` permission mode of `claude`.
- Protecting against prompt injection. Agents read issues, PRs and comments as they are, whoever wrote them.
- Refreshing the access token during a run.
- Removing the worktrees of finished issues.
