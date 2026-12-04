<!--
Title: "Area: what changed, in plain words". The area is the part touched: App, iPhone, Server,
CLI, MCP, Sync, Threads, Settings, Website, Docs, or a screen by name.
e.g. "Machine size: a project default, and a size per new thread"
One PR = one underlying problem. Split unrelated changes.
Delete any section that truly doesn't apply.
-->

## TL;DR

<!-- One or two sentences a teammate who wasn't in the room would understand.
Use the words PRODUCT.md uses. -->

## Problem

<!-- What's wrong or missing, and why it matters now. Expected vs. actual behavior.
Link the issue: Closes #___ -->

## Change

<!-- How this solves it. Call out any decision a reviewer might question,
and what you considered and rejected.
A new feature not in PRODUCT.md is a suggestion: label it as one. UI follows DESIGN.md.
New library? Say which, why it's needed, and what it adds to the build. -->

## Screenshots

<!-- UI changes: put the images here, so they show on this page. Naming the files,
or saying where they are in the repository, is not enough.
- Before/after screenshots. A new screen or component has no "before": show it as it is now.
- The Mac app and the iPhone app, if the change shows on both.
- A short recording for motion or interaction.
- The Mac app takes its own: build it with `--features snapshot` and run it with
  FLOTILLA_OFFLINE=1, FLOTILLA_DB (a scratch copy), FLOTILLA_SNAPSHOT_DIR and
  FLOTILLA_SNAPSHOT_SCRIPT (e.g. "open:<thread title>;wait:2000;shot:after"). No screen
  recording needed; see crates/flotilla-app/src/snapshot.rs.
- Upload with the gh CLI: `gh pr create --attach './page.png#What it shows'`,
  or `gh pr edit <number> --attach ...` once the PR is open. Write `![What it shows](./page.png)`
  in this section and gh points it at the uploaded file.
Reference screenshots changed? Say why the new look was intended.
Delete if the PR changes no UI. -->

## Diagrams

<!-- Non-UI changes: show how data flows or state changes, before and after.
A Mermaid block works, e.g. a sequence diagram of the app, the engine and boat.
Delete if there is nothing worth drawing. -->

## Review guide

<!-- Where to start and what to skim.
- Start here: `path/to/core_file`
- Mechanical / generated (skim): `...`
- Risky bits: flotilla-proto (the Mac app, the server and the iPhone app all speak it), the
  SQLite schema and MESSAGES_VERSION, what's sent to boat, secrets (Keychain, API keys),
  deleting VMs or data, perf -->

## Verification

<!-- What you actually ran or clicked, and what you saw. `script/signoff` runs the checks;
this is what you did beyond them. "Tests pass" alone isn't enough.
- Manual steps in Flotilla Dev (`script/bundle-macos --dev`, its own database and VMs)
  or `cargo run -p flotilla-app`, and the results
- What you could NOT check -->

## Rollout & risk

<!-- Does it change flotilla-proto, so the Mac app, the server and the iPhone app must be
updated together? Does it migrate the database or bump MESSAGES_VERSION?
Does it need a release (RELEASING.md)? How to roll back?
Write "Low risk, no rollout steps" if that's honestly true. -->

<!-- Written with an AI? End with the model that wrote it, e.g. "Created with Claude Opus 5.5." -->
