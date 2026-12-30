# Coding Agent Orchestrator Specification

## 1. Overview

A Rust program that watches the issues of a GitHub repository and runs Claude Code (`claude`) or Codex CLI (`codex`) on those that are ready. Progress is tracked with GitHub [issue statuses](https://blog.github.com/changelog/2026-11-23-issue-statuses-and-repository-boards-are-in-public-preview/).

It assumes a human-in-the-loop workflow: agents do the work, and humans review, approve and merge it. Letting agents merge would require mature CI, which is hard to have from the start.

### Principles

- Keep the implementation as small as possible. Rely on existing crates and on the features of the agent CLIs.
- Do not add handling for cases that this document assumes away (section 3) or leaves out (section 10).

### Workflow of an issue

GitHub changes the status automatically in these steps.

1. The assignee assigns an issue of type `Task` to themselves. The status becomes `Todo`.
2. The orchestrator starts an agent, which works in its own worktree and opens a draft PR linked to the issue. The status becomes `In progress`.
3. When the work is done, the agent requests a review from the assignee and then marks the PR as ready for review. The status becomes `In review`.
4. The assignee reviews the PR. On "Request changes", the orchestrator starts the agent again, which converts the PR back to a draft, addresses the review, requests a re-review and marks the PR as ready again.
5. The assignee approves and merges the PR, which closes the issue. The status becomes `Done`.

If the agent cannot proceed without a human, it comments the reason on the issue and sets the status to `Backlog`. The orchestrator does the same if the agent CLI fails. The issue is picked up again once a human moves it back to `Todo`.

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

- Everyone who can write issues, PRs and comments in it is trusted. A private repository is strongly recommended, since anyone can usually write them in a public one. Agents follow what they read there, without protection against prompt injection (section 10).
- Issue statuses, the issue type `Task` and draft PRs are available in it. For private repositories, draft PRs depend on the GitHub plan.

Environment:

- The repository is already cloned, and the orchestrator is started from the cloned directory.
- `--worktree-dir` is reserved for this repository’s issue worktrees. Each existing `issue-<ID>` directory is a valid worktree for that issue.
- `origin` is an HTTPS URL and points to the repository that holds the issues.
- `git` and `gh` are installed.
- The selected coding agent (`claude` or `codex`) is installed and authenticated.
- At most one orchestrator runs per repository and assignee.

Issues and PRs:

- An issue is assigned to only one user.
- An issue has at most one open PR linked to it. If a closed issue is reopened, a new PR is created.

Behavior of humans and agents:

- Humans do not modify an issue directly (e.g. its type, assignee, status or blockers) while it is executable.
- Humans do not withdraw a "Request changes" review.
- The selected agent is capable and ethical enough to follow its instructions and act within its intended bounds. The orchestrator gives each agent the app's credentials and its own worktree, but does not enforce their use.

## 4. Architecture

| Component | Description |
|---|---|
| `Config` | Command-line arguments |
| `GitHubClient` | Thin, generic wrapper around the GitHub API |
| Scheduler | Tokio task started by `main`. Finds executable issues and runs agents in parallel within the configured limit |
| Agent runner | Tokio task started by the scheduler, one per running issue. Prepares the worktree, runs the selected coding agent in it and handles the result |

`Config` and `GitHubClient` live until the process exits, so they are leaked and shared as `&'static`:

```rs
let config: &'static Config = Box::leak(Box::new(Config::parse()));
let client: &'static GitHubClient = Box::leak(Box::new(GitHubClient::new(config).await?));
// Start the scheduler and wait for it. Exit with an error if it panics
```

`Result` in this document is [`anyhow::Result`](https://docs.rs/anyhow/latest/anyhow/type.Result.html).

## 5. Configuration

Use [clap](https://docs.rs/clap/latest/clap/) to parse the command-line arguments. All arguments except `--model` are required.

| Argument | Value |
|---|---|
| `--app-id` | GitHub App ID (`u64`) |
| `--private-key-path` | Path to the app's PEM private key |
| `--max-parallel` | Maximum number of agents running in parallel (positive integer) |
| `--poll-interval` | Seconds between polls (positive integer) |
| `--assignee` | GitHub username |
| `--worktree-dir` | Parent directory for issue worktrees |
| `--agent` | `claude` or `codex`, used for all issues |
| `--model` | Model to use (optional) |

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
```

### `GitHubClient::new`

1. Read the repository owner and name from `git remote get-url origin`.
2. Authenticate with the app ID and private key. Get the installation ID, app slug and permissions from [`GET /repos/{owner}/{repo}/installation`](https://docs.github.com/en/rest/apps/apps#get-a-repository-installation-for-the-authenticated-app).
3. Require `write` for `contents`, `issues` and `pull_requests`. Report the missing permission on failure.
4. Authenticate as the installation for subsequent API requests.
5. Get the bot's user ID from `GET /users/<app slug>[bot]`.
6. Check that issues can be assigned to the assignee with `GET /repos/{owner}/{repo}/assignees/{assignee}`. The username is case-sensitive.

If any step fails, the orchestrator exits with an error.

### Other methods

- `graphql`: set `owner` and `name` to the target repository and use [`Octocrab::graphql`](https://docs.rs/octocrab/latest/octocrab/struct.Octocrab.html#method.graphql). GraphQL can return HTTP 200 with `errors` in the body; return `Err` in that case.
- `create_comment`: use [`IssueHandler::create_comment`](https://docs.rs/octocrab/latest/octocrab/issues/struct.IssueHandler.html#method.create_comment).
- `update_issue_status`: use [`Octocrab::patch`](https://docs.rs/octocrab/latest/octocrab/struct.Octocrab.html#method.patch) on `/repos/{owner}/{name}/issues/{id}` with the body `{"status": "<name>"}`.

[Issue statuses](https://docs.github.com/en/issues/tracking-your-work-with-issues/learning-about-issues/about-issue-statuses) are in public preview, so verify their behavior against a real repository.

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
      first: 10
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

Repeat the query with `$cursor` set to `endCursor` while `hasNextPage` is true. The query returns only open `Task` issues assigned to the assignee.

Check self-assignment and skip issues with no status, `Draft` or `Backlog`. Closed statuses (`Done`, `Not planned` and `Duplicate`) are unreachable because the query filters by `states: OPEN`.

```rs
let self_assigned = issue.last_assigned_event.is_some_and(|event| {
    event.actor == Some(&config.assignee) && event.assignee == Some(&config.assignee)
});
if !self_assigned {
    return None;
}

let executable = match issue.status? {
    Draft | Backlog => false,
    Todo => issue.blocked_by.iter().all(|blocker| blocker.state != Open),
    InProgress => true,
    InReview => issue
        .linked_prs
        .iter()
        .find(|pr| pr.state == Open)
        .is_some_and(|pr| {
            !pr.requested_reviewers.contains(&config.assignee)
                && pr.latest_review == Some(ChangesRequested)
        }),
    _ => unreachable!("closed status on an open issue"),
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
```

### Preparing the environment variables

Issue a fresh GitHub App installation token for each run. Set `GH_TOKEN` for `gh` and use `gh` as Git's credential helper. Tokens expire after one hour.

Set the commit author and credential helper through `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>`. Clear existing helpers first so Git uses the app's credentials.

```rs
let git_config = [
    ("user.name", client.bot.name.as_str()),
    ("user.email", client.bot.email.as_str()),
    ("credential.helper", ""),
    ("credential.helper", "!gh auth git-credential"),
];
```

### Preparing the worktree

Reuse `<worktree_dir>/issue-<ID>` if it exists. Otherwise, create it from the default branch of `origin` with the environment above.

```sh
git fetch --no-write-fetch-head origin HEAD:refs/heads/issue-<ID>
git worktree add <worktree_dir>/issue-<ID> issue-<ID>
```

Each fetch targets only the issue branch and skips `FETCH_HEAD` so runners can fetch in parallel.

### Running the agent

| Agent | Command |
|---|---|
| Claude Code | `claude -p --permission-mode auto -c --output-format json` |
| Codex | `codex exec --approve-for-me resume --last --json` |

```rs
let mut command = config.agent.command();
if let Some(model) = &config.model {
    command.args(["--model", model]);
}

let output = command
    .arg("--")
    .arg(prompt)
    .current_dir(worktree)
    .envs(env)
    .stdin(Stdio::null())
    .kill_on_drop(true)
    .output()
    .await?;
```

- `-c` and `resume --last` resume the latest session in the issue's worktree or start a new one if none exists.
- Agents run unattended, so `--permission-mode auto` and `--approve-for-me` enable automatic review of permission requests.

### Handling the result

- On exit code 0, take no further action on the issue.
- On failure, comment the reason on the issue and set its status to `Backlog`.

Return the `IssueId` in both cases, even if commenting or updating the status fails.

### Prompt

Every prompt includes the issue number, the assignee's GitHub username and instructions specific to the issue status.

Tell the agent that the current directory is a dedicated Git worktree for this issue and that it must do all repository work there.

#### Instructions by issue status

| Status | Instructions |
|---|---|
| `Todo` | Read the issue and comments. Start work or continue where you left off. |
| `In progress` | Review the issue, existing changes and any linked PR, then resume the work. |
| `In review` | Read and address the PR review comments. |

#### Shared instructions

For every status, instruct the agent to follow these steps in order.

1. Reuse any open PR linked to this issue and convert it to a draft if needed. Otherwise, open a linked draft PR as soon as there is something to commit.
2. Finish the work and push it.
3. Request a review from the assignee, even if they have already reviewed the PR.
4. Mark the PR as ready for review.

Before requesting a re-review, reply briefly to each review comment, in its thread if it has one or in a PR comment otherwise. Leave threads unresolved, and edit the PR description only if it is no longer accurate.

Leave the issue status unchanged unless human input is required. In that case, comment the reason on the issue, set it to `Backlog` and exit.

## 9. Logging

Use [tracing](https://docs.rs/tracing/latest/tracing/) with the default formatter of [tracing-subscriber](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/) (`tracing_subscriber::fmt::init()`). Log only these events, to the terminal:

| Level | Event | Fields |
|---|---|---|
| `INFO` | The orchestrator started | repository, assignee |
| `INFO` | An agent started | issue, status |
| `INFO` | An agent finished successfully | issue, plus agent-specific metrics when available |
| `WARN` | An agent failed (section 8) | issue, reason, plus agent-specific metrics when available |
| `ERROR` | Fetching issues, commenting or updating a status failed | issue (if any), error |

### Claude Code

Read metrics from the JSON output of `claude`.

- Turns — `num_turns`
- Total cost — `total_cost_usd` (cumulative for the session)
- Permission denials — length of `permission_denials`

### Codex

Read metrics from the last `turn.completed` event in the JSONL output of `codex`.

- Input tokens — `usage.input_tokens`
- Output tokens — `usage.output_tokens`

## 10. Out of scope

These were considered and deliberately left out. Do not implement them.

- Adding a sandbox beyond the selected CLI’s own permission controls.
- Protecting against prompt injection. Agents read issues, PRs and comments as they are, whoever wrote them.
- Refreshing the access token during a run.
- Removing the worktrees of finished issues.
