# Coding Agent Orchestrator

Polls a GitHub repository for `Task` issues that you assigned to yourself and runs [Claude Code](https://code.claude.com/docs) or [Codex CLI](https://developers.openai.com/codex/cli/) on the ones that are ready. Progress is tracked with GitHub [issue statuses](https://blog.github.com/changelog/2026-11-23-issue-statuses-and-repository-boards-are-in-public-preview/), which are in public preview.

See [SPEC.md](SPEC.md) for details.

> [!WARNING]
> This is a personal, experimental project. No stable release is planned and pull requests are not accepted, but discussions are welcome.

> [!CAUTION]
> Agents follow what they read in issues, pull requests and comments. Use this only with a repository where everyone who can write them is trusted. A private repository is strongly recommended.

## Requirements

- Rust
- `git` and `gh`
- An authenticated CLI for the selected agent (`claude` or `codex`)
- A GitHub repository with issue statuses, the issue type `Task` and draft PRs available
- A GitHub App installed on the repository, with read/write access to contents, issues and pull requests, and its private key

## Recommended setup

### Protect the default branch

This keeps agents from changing the default branch without your review. In Settings > Rules > Rulesets of the target repository, create an active branch ruleset that targets the default branch, with these rules:

- Require a pull request before merging, with at least 1 required approval
- Block force pushes
- Require status checks to pass before merging (optional), if you have CI

Do not add the GitHub App to the bypass list: agents act as the app and must not be able to skip the rules.

## Installation

```sh
cargo install --path .
```

## Usage

Start the orchestrator from a clone of the target repository whose `origin` is an HTTPS URL:

```sh
coding-agent-orchestrator \
    --app-id <APP_ID> \
    --installation-id <INSTALLATION_ID> \
    --private-key-path <PATH_TO_PEM> \
    --max-parallel <MAX_PARALLEL> \
    --poll-interval <SECONDS> \
    --assignee <GITHUB_USERNAME> \
    --worktree-dir <PATH_TO_DIR> \
    --agent <AGENT>
```

Use `claude` or `codex` for `<AGENT>`. To specify a model, add `--model <MODEL>`.
