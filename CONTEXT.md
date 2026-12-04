# Context: the words Flotilla uses

One name per concept, the same in the code as in what users see (Domain-Driven Design's
ubiquitous language). When you name a type, a function, a flag, a column or a label, use these.

## Terms

| Term | What it is | Don't call it |
| --- | --- | --- |
| **Server** | A Flotilla engine and its database, with its own `server_id`: the hub that clients connect to. The app's own engine ("This Mac") is a server too. | host (in what users see), backend, hub |
| **Client** | Anything that connects to a server to use it: the desktop app (Mac, Linux), the iPhone app, and assistants. It pairs once with a one-time code and then holds a token. A client is connected to exactly one server at a time. Settings → Clients lists them. | device, machine, peer |
| **Assistant** | An outside agent (Claude Code, OpenClaw, Hermes…) using Flotilla through `flotilla mcp`: a client limited to `Scope::Assistant` (`flotilla pair --assistant`, `flotilla connect`). | agent, agent device, MCP client (except for OAuth's own "client", below) |
| **Agent** | A coding agent (Claude Code, Codex, OpenCode) working in a thread. Only this. It runs in the thread's VM, or, with agents on the server, on the server itself, with its tools in the VM. | assistant, harness (in what users see) |
| **Agents on the server** | A thread whose agent runs on the server (`server_agents`), with every tool it uses running on a runner (for now, the thread's VM). Experimental: `FLOTILLA_AGENTS_ON=server`. | local agents, server runner |
| **Agent tools** | The tools the server gives an agent on the server, through its own MCP server named `flotilla`: `vm_bash`, `vm_read`, `vm_write`, `vm_edit`, `vm_grep`, `vm_glob`, `read_thread`, and the hand-off tools `agent`, `delegate`, `message`, `cancel` with `ask` (not for an agent another one started in the VM). One token per turn, for one thread. Not `flotilla mcp`, which is for assistants. | the MCP (ambiguous), assistant tools |
| **Thread** | One agent's work: its messages, its VM, its branch and pull request. | conversation, session, chat |
| **Project** | A repo the user works on, with its setup and a prepared VM its threads start from. | environment (that's boat's), repo (when you mean the project), template |
| **Setup** | What a project runs to prepare its VM (`.agents/setup`), and that prepared state. | template, environment |
| **VM** | The cloud machine a thread runs in (boat.dev's). | sandbox, box (in what users see) |
| **Machine** | A computer, physical or virtual. Not a role: say server, client, VM or runner for what it does. | (don't use it for a client) |
| **Runner** | A machine that runs an agent's tools for a server and connects out to it, like a GitHub Actions runner. Boat VMs are hosted runners; the user's own Mac or Linux box can be a self-hosted runner. Agents themselves run on the server. *For now a thread's VM is reached through boat's exec API (`server_agents::ThreadVm`); the runner program is still to come.* | executor (dropped), worker; don't use "runner" for anything else |
| **Grant** | A permission the user signs for a project (or one thread) to use one of their own runners. *Coming in another PR: no code yet.* | don't use "grant" for anything else |

Scopes, what a client may do: `full` (the apps) and `assistant` (an assistant through
`flotilla mcp`: no deleting, merging, settings, keys, projects or clients).

Outside words we keep because they're someone else's:

- **APNs device token**: Apple's name for the push token an iPhone registers (`push.register`,
  the relay's `token`, `BadDeviceToken`). It names the phone's push address, not a client.
- **OAuth client** and **authorization code grant**: remote MCP's sign-in (`fmc_…` client ids,
  `AuthCode` in `flotilla-server/src/mcp.rs`). OAuth's words; each OAuth client signs in as an
  assistant.
- **boat's words**: a boat *environment* (`flotilla_proto::Environment`, shown as "boat
  environments" in Settings), a boat *conversation* (`conversation_id`), boat's *sandbox* (our
  VM, below). Not ours: don't use them for our own things.
- Apple and OS APIs (`UIDevice`, `kSecAttrAccessible…ThisDeviceOnly`, `/dev/…`).

## Legacy names kept on purpose

Frozen for compatibility. Each has a comment where it's defined; remove the aliases once
servers, apps and tokens older than the release that renamed devices to clients are gone.

Wire aliases (the server still accepts these; nothing new sends them):

- Requests `devices.pair`, `devices.revoke`, `devices.rename` (now `clients.*`), and
  `clients.rename`'s old `device` field (now `client`). New apps send `clients.*`, which a
  server of 0.1.0 doesn't know: update the server before the apps.
- Scope `agent` (now `assistant`), as read from the wire and from the database.
- CLI: `flotilla devices` (now `flotilla clients`) and `flotilla pair --agent` (now
  `--assistant`), hidden.

Wire names still sent, because clients and servers already in use read them:

- The view key `devices` and its data's `devices` list (`ViewKey::Clients`, `Clients::clients`
  in Rust): an older iPhone or Mac app subscribes with it and reads the view back by it.
- `welcome.device` (`Welcome::client`): the client this connection is.
- `POST /v1/pair`: the request's `device_name` (`PairRequest::client_name`) and the answer's
  `device` (`Paired::client`), so a new app can still pair with an older server.
- Scope `agent` on the wire (`Scope::Assistant`): an older server refuses a hello with a scope
  it doesn't know, and an older app's Clients list would fail to read. The database stores
  `assistant`.

Stored names:

- Token prefix `fdt_` ("Flotilla device token") on client tokens: tokens already issued keep
  working, and one prefix keeps `util::redact` and the token checks simple.
- Where a client keeps its tokens: the Keychain service `flotilla-device` (`flotilla-dev-device`
  for dev builds), the same-named folder on Linux, and the iPhone's Keychain service
  `com.useflotilla.flotilla.device-token`. Renaming them would sign every install out.
- The lock beside the database, `flotilla.db.devices.lock`: an older `flotilla` and a newer
  one revoking or rebuilding at once must take the same lock.
- Database migrations 10 and 15 still say `devices` and `device_id`: migrations never change
  once shipped. Migration 18 renames them to `clients` and `client_id`, and stored scopes
  `agent` to `assistant`.
- The desktop app's own file was `device.json`: read when there's no `client.json` yet, and
  moved. Its old keys `device` and `let_devices_in` are read too. The iPhone keeps its saved
  pairing's `"device"` key and its `deviceName` setting as they are.
- An assistant's token on the machine that ran `flotilla connect`: the Keychain service
  `flotilla-agent` (`flotilla-dev-agent`) and the `agent-<hex>` account or file name.
- The push relay (`relay/`) never said device for a client: its "device token" is APNs's.

## Mismatches still to fix

Code names that differ from what users see. Don't add to them; rename when the code is free.
Users see the first name; the code says the second.

- **VM → sandbox.** boat calls a VM a sandbox, and so does much of our code: `sandbox_id`,
  `BoatClient`, `flotilla-core/src/lifecycle.rs`, `sync.rs`, `normalize.rs`. Another PR is
  changing that code now.
- **Server → host.** `flotilla_engine::host`, `struct Host`, `Peer`, "the app's own host".
  Users see Server, and This Mac (This computer on Linux) for the app's own.
- **Setup (the prepared VM) → template.** `template_sandbox_id`, `template_sha`,
  `forget_template`, the `projects` columns. PRODUCT.md: the UI never says template.
- **Agent → provider, harness.** `provider` on threads, the catalog and spend; `harness` in
  places; the CLI's `--provider` flag and the MCP tools' descriptions ("harnesses") show it.
  (The docs' "model providers", Anthropic and OpenAI, are something else.)
- **Hand-off → orchestrate, parent, child.** `flotilla_core::orchestrate`, `Thread::parent`,
  `CHILD_NOTE`. Users see "hand off", "waiting on a hand-off", "From".
- **Subagents → lineage.** `Lineage`, the thread view's `lineage`. Users see "N subagents
  running" in the apps, while the docs (agents.html) say "agents" for that bar and keep
  "subagents" for an agent's own: the apps and the docs disagree too.
- **Models → catalog.** `Catalog`, the `catalog` view. Users see Models (`flotilla models`,
  `list_models`).
- **Titles and previews → summaries.** `summaries.test`, `flotilla_model::summarize`.
- **Usage → usage, agent_usage, spend.** The Usage tabs VMs and Agents are `Usage` and
  `AgentUsage` / `spend` in code.
- **Server setup → doctor.** `Doctor`, `doctor.run`; `flotilla doctor` shows it. "Setup" here
  is the server's checks, not a project's setup.
- **Machine size → machine_type.** boat's field name (`machineType`).
- **Question → ask.** `asks`, `thread.answer`; agents call the `ask` tool, so this one may stay.
