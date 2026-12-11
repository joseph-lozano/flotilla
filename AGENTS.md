# Agents

Use the terms in [CONTEXT.md](CONTEXT.md), in code and in what users see.

## No comments

Don't write comments in code or config. Name things so the code says what it does, and put the why in the commit message or the pull request description.

These are allowed:

- Doc comments: `///` and `//!` in Rust, `///` in Swift and TypeScript, `/** */`, and Python docstrings. They're also the CLI's `--help` text and the protocol schema's descriptions.
- Comments a tool reads: a shebang, `swift-tools-version`, a Dockerfile's parser directives, `shellcheck`/`noqa`/`@ts-`/`eslint-` directives, and the version after a GitHub Action pinned to a SHA.

`script/lint-comments` fails on any other comment, and `script/lint-comments --fix` deletes them. `script/signoff` runs it as the `comments` check.

## Pull request descriptions

When you open a pull request or update its description, follow [`.github/pull_request_template.md`](.github/pull_request_template.md). `gh pr create --body` doesn't apply it, so write the body from it yourself.

## Pull request checks

Pull requests aren't checked on GitHub. After every push to a pull request's branch, run `script/signoff`: it runs the checks and signs off on each one with [gh-signoff](https://github.com/basecamp/gh-signoff), and the pull request can't merge without them.

- It exits 1 if a check failed: fix it, commit, push, and run it again.
- `warning: not posted to GitHub` usually means HEAD isn't pushed: push, and run it again. If the error above it says you can't write to the repo (such as a 403, from a fork), don't run it again: a maintainer signs off.
- Say in your reply if it skipped anything, such as `swift test` off a Mac.
