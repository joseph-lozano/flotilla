# Flotilla's client protocol

How Flotilla's clients (the desktop and iPhone apps, the `flotilla` CLI, and assistants through `flotilla mcp`) talk to a Flotilla server, for anyone writing another client. The words are `CONTEXT.md`'s: a **client** is anything that connects to a server, an **assistant** is an outside agent using Flotilla as a client, and an **agent** is a coding agent working in a thread.

- **`schema.json`**: every message, as JSON Schema (draft-07), generated from `flotilla-proto`'s types. Don't edit it by hand: `cargo test -p flotilla-proto` fails when it's out of date, and `FLOTILLA_WRITE_SCHEMA=1 cargo test -p flotilla-proto schema` writes it.
- **`asyncapi.yaml`**: the WebSocket, its two message kinds and how to sign in, for tools that read AsyncAPI (docs, code generators). It points into `schema.json`.
- **This page**: how it fits together.

The Rust types are the source of truth: `flotilla_proto::wire` (frames), `msg` (views, notes), `cmd` (requests and answers), `delta` (how views change). `flotilla-client` is a complete client in Rust. The iPhone app's `FlotillaKit` is one in Swift.

## The big picture

One **server** holds everything: the engine, the SQLite database, the boat.dev VMs the agents run in, and GitHub. Every UI is a **client** of it, over one WebSocket (`/v1/ws`). On "This Mac" the server runs inside the desktop app, and the app's window still talks to it as a client would.

```mermaid
flowchart LR
  subgraph Clients
    MAC["Desktop app"]
    IOS["iPhone app"]
    CLI["flotilla CLI"]
    MCP["Assistants (flotilla mcp)"]
  end
  subgraph Server["Flotilla server"]
    HOST["Host: views, requests, notes"]
    ENG["Engine"]
    DB[("SQLite")]
  end
  MAC -- "WebSocket (in-memory on This Mac)" --> HOST
  IOS -- "WebSocket + client token" --> HOST
  CLI -- "Unix socket" --> HOST
  MCP -- "assistant-scoped client" --> HOST
  HOST <--> ENG
  ENG <--> DB
  ENG <--> BOAT["boat.dev VMs"]
  ENG <--> GH["GitHub"]
```

## Four kinds of traffic

Every frame is one JSON object, tagged by `t`.

| Kind | Frames | What it's for | After a reconnect |
|---|---|---|---|
| **Views** | `sub`, `unsub`, `resync` up; `snap`, `delta` down | The state a screen shows: the sidebar, a thread, settings. A view is a JSON object at a revision. | The client says the revision it holds; the server sends what changed since. |
| **Requests** | `req` up; `progress`, `res` down | Doing things: start a thread, send a message, add a project. A request's views change before its answer arrives. | Answers are numbered (`n`) and sent again. |
| **Notes** | `note` down, to every client | Things that happened: a turn finished, an agent asked something, a PR merged. | Numbered, as answers are. |
| **Live text** | `live` down, to clients with that thread open | An agent's words as it writes them, whole each time. | Never stored or replayed: the thread's view gets the final text. |

## Connecting

A new client pairs once: a one-time code, made on a client already paired, swapped for a token. Every connection then opens with `hello`. The server answers `welcome`, catches each view up, and says `synced`: from then on what the client shows is live.

```mermaid
sequenceDiagram
  autonumber
  participant C as Client
  participant S as Server
  Note over C,S: Once per client
  C->>S: POST /v1/pair {code, device_name, platform}
  S-->>C: {device, token, server}
  Note over C,S: Every connection
  C->>S: WebSocket /v1/ws (Authorization: Bearer token, flotilla-protocol: 1)
  C->>S: hello {session, epoch, subs with the revision held, got}
  S-->>C: welcome {epoch, resumed, seen, caps}
  S-->>C: snap or deltas for each view held
  S-->>C: synced
```

Some wire names are older than the words: the view key `devices`, `welcome.device` (the client this connection is), `POST /v1/pair`'s `device_name` and `device`, and the scope `agent`. They stay so older apps and servers keep working (`CONTEXT.md`, "Legacy names kept on purpose").

```json
{"t":"hello","proto":1,"app":"my-client","version":"0.1.0","platform":"linux","session":"s-1","epoch":null,"subs":[],"got":null}
{"t":"welcome","proto":1,"server":{"id":"srv_1001581097ed","version":"0.1.0"},"epoch":"eaacba3e940140e0bdcdc253000cb962","resumed":true,"seen":184,"caps":["deltas","resume","progress","blobs"],"device":null}
```

## Views

A view is sent whole once (`snap`, at a revision), then as `delta`s, each from the revision the client holds (`base`) to the next (`rev`). The client keeps a copy and applies them. If it sees a gap, or can't apply one, it asks for the view whole again (`resync`).

| View | Key | What it holds |
|---|---|---|
| `sidebar` | | Threads, projects, environments, the engine's state |
| `thread` | thread id | One thread: its messages, PR, children, VM |
| `settings` | | Settings, projects, skills, the setup checks |
| `project` | project id | A project's setup scripts and runs |
| `catalog` | | boat's models |
| `devices` | | The clients paired with the server (`devices` on the wire, its name from before clients were called that) |
| `schedules` | | Scheduled prompts |
| `agent_usage` | | What the agents spent |
| `mentions` | thread id | A thread's skills and files, for the composer |

```json
{"t":"sub","view":"thread","key":"t1"}
{"t":"snap","view":"schedules","rev":14,"data":{"schedules":[]}}
{"t":"delta","view":"sidebar","base":11,"rev":12,"ops":[{"op":"del","field":"threads","keys":["t2"]}]}
```

A delta's ops change the view's JSON. A field that changed is replaced whole, except the long lists, which go entry by entry by key: a thread's messages by `seq`, the sidebar's threads by id.

| op | Means |
|---|---|
| `set` | A field, replaced whole |
| `unset` | A field gone |
| `put` | An entry of a keyed list, new (appended) or changed (in place) |
| `del` | Entries of a keyed list gone, by key |
| `order` | A keyed list's keys in their new order, when the puts and dels don't leave it so |

An op a client doesn't know (from a newer server) is skipped, and the revision still moves on.

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  C->>S: sub thread t42
  S-->>C: snap thread t42, rev 7
  S-->>C: delta 7 → 8 (put messages, seq 31)
  S-->>C: delta 8 → 9 (set title)
  S-->>C: delta 11 → 12 (the client holds 9: a gap)
  C->>S: resync thread t42
  S-->>C: snap thread t42, rev 12
```

## Requests

A request is `m` (its method) and `p` (its parameters), with an id the client picks: ids only grow. Long requests send `progress` first (repos a page at a time, scripts suggested). The views a request changes come before its `res`, so by then the screen already shows the result. A failure is `{"Err": "a message for the user"}`.

```json
{"t":"req","id":17,"m":"thread.send","p":{"thread":"t1","text":"Ship it","files":[],"local":"local-13"}}
{"t":"res","id":17,"result":{"Ok":"done"},"n":1}
```

The methods are `Request` in `schema.json` (and `flotilla_proto::cmd`): threads (`thread.new`, `thread.send`, `thread.stop`…), projects, pull requests, settings, clients, schedules, search.

## Reconnecting

`hello` carries the client's **session** (random, one per run), the server's **epoch** its revisions came from, the revision it holds of each view, and the last numbered answer or note it got (`got`). The server sends only what it missed. A request after `welcome.seen` never arrived, and should be sent again. After a server restart (a new epoch), or for a session it forgot, every view comes whole.

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  Note over C,S: the connection drops, the client keeps its copy
  C->>S: hello {same session, epoch E1, subs with revisions, got 118}
  alt same server run, session known
    S-->>C: welcome {resumed: true, seen: 15}
    S-->>C: the deltas each view missed
    S-->>C: answers and notes 119, 120…
  else a new epoch, or the session forgotten
    S-->>C: welcome {resumed: false}
    S-->>C: every view whole
  end
  S-->>C: synced
```

## Who may do what

| Way in | Needs | Scope |
|---|---|---|
| TCP WebSocket (`flotilla serve`, or the desktop app letting other clients connect) | A paired client's token (`Authorization: Bearer fdt_…`). It listens on this machine: reach it through Tailscale or a TLS proxy. | Full, or Assistant if paired as one |
| The server's Unix socket | This machine's own user | Full, or narrowed with `hello.scope` |
| Remote MCP (optional) | OAuth, as an assistant | Assistant |
| Web pages | Refused today: a request with an `Origin` header is turned away | |

**Full** is everything the apps do. **Assistant** (`agent` on the wire, its name from before) may read and search threads, see projects and models, start threads, send, answer its agents' questions, interrupt, archive and open previews. It may subscribe to the sidebar, threads and models only, and may not upload.

Beside the socket: `GET /.well-known/flotilla` (the server's id, version, protocol and capabilities), `GET /v1/health`, `POST /v1/pair`, and `PUT /v1/blobs` for attachments.

## Versions

The protocol's version is 1 (`flotilla_proto::PROTOCOL`). A client says it in the `flotilla-protocol` header (or `?proto=`), and a server that speaks another answers the upgrade with 426. Fields added with defaults don't need a new version, so a client should ignore fields it doesn't know. What a server can do beyond the version is in its capabilities (`deltas`, `resume`, `progress`, `blobs`): check those, never the version number.
