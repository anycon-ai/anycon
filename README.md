<p align="center">
  <img src="web/public/logo.svg" width="80" alt="Anycon logo">
</p>

<h1 align="center">Anycon</h1>

<p align="center">
  <strong>Your coding agents keep working when you leave your desk.</strong>
</p>

<p align="center">
  They run on your own machine. You watch, approve, and hand out the next task from a phone browser.<br>
  Nothing to install on the phone.
</p>

<p align="center">
  <a href="#quick-start"><strong>Quick start</strong></a> ·
  <a href="#features">Features</a> ·
  <a href="https://hub.anycon.ai">Web UI</a> ·
  <a href="#documentation">Docs</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/anycon-ai/anycon/releases"><img src="https://img.shields.io/github/v/release/anycon-ai/anycon?label=release&color=2563eb" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-2563eb" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux%20%7C%20Windows-555" alt="Runs on macOS, Linux, and Windows">
</p>

<p align="center">
  <img src="docs/assets/readme/en/hero.webp" width="100%" alt="Animation of a phone in front of the Anycon Web UI on a desktop: the inbox is empty, a permission request arrives, the session opens, Allow is tapped three times, and the agent fixes the failing test">
</p>

An agent stops halfway through a task to ask whether it may run a command, and you are on a train. Open a web page on your phone, read what it did, tap **Allow**, and it carries on. Then type the next idea before you forget it.

That page is Anycon. The machine that runs your agents (a Mac mini at home, a workstation, a server) dials out to a small relay called the **hub**, and your browser meets it there. You don't need a public IP, a VPN, or port forwarding.

It drives Claude Code, Codex, and [eight more agents over ACP](#supported-agents). If an agent is installed and signed in on that machine, Anycon can run it.

## Why Anycon

- **Work doesn't wait for you.** Sessions run on your machine whether or not a browser is open. From your phone you read what happened, approve or deny a request, reply, or start something new.
- **Nothing to install on your phone.** The Web UI is the whole client: a page in any modern browser. No app store, no VPN app, no SSH client. Adding it to the home screen is optional.
- **Your machine, your subscriptions.** Agents work in your real checkouts, with your local databases, GPUs, credentials, and tools already in place. Anycon runs the agent CLIs you are already signed in to. It doesn't resell tokens.

Underneath:

- **End-to-end encrypted.** Session history stays on your machine. Clients and the daemon talk over Noise sessions, and the hub routes ciphertext and only sees metadata. There is one big caveat, about the Web UI's code: read the [privacy model](#privacy-model).
- **Every agent in one place.** Each agent keeps its own models, reasoning levels, and permission modes. The clients learn them from the daemon.
- **Self-host in one container.** The hub is one Docker image and one SQLite file. Or start on the public hub and move later. The code is Apache-2.0.

## Quick start

A few commands on the machine that runs your agents, then a web page on any device. You need two things: the `anycon` binary on that machine, and a hub. The steps below use the public hub at [hub.anycon.ai](https://hub.anycon.ai). To use your own, see [Run your own hub](#run-your-own-hub).

**1. Install `anycon`** on the machine that runs your agents. The daemon and the CLI are the same binary.

| Platform             | Command                                                                                     |
| -------------------- | ------------------------------------------------------------------------------------------- |
| macOS, Linux         | `curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh \| sh`  |
| Windows (PowerShell) | `irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 \| iex`       |

The script installs to `~/.local/bin`. If that folder is not on your `PATH`, it prints the line to add. This install can update itself: run `anycon update`, use **Update now** in the node's settings in the Web UI, or turn on automatic installation with `anycon config set update.auto true`. Homebrew also works (`brew install anycon-ai/tap/anycon`), but then you upgrade with `brew upgrade anycon`. Windows installs and source builds can't update themselves either.

**2. Connect it to the hub and start it.**

```bash
anycon init
```

It asks three questions and explains each one; press Enter to take the suggested answer: the hub (the public hub), the workspace folder (`~/anycon`) and a name for this machine (its hostname). After writing the configuration it offers to start the daemon now and at every login, waits until the daemon is connected to the hub, and prints a 16-character pairing code.

For scripts, give every value and skip the questions: `anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes`, then `anycon service install` (starts the daemon now and at login; `anycon daemon` runs it in the foreground instead) and `anycon pair` (prints the pairing code and a link; `--qr` draws a QR code).

**3. Open [hub.anycon.ai](https://hub.anycon.ai)** in a browser, sign in with your email address, and enter the pairing code. Every folder under `~/anycon/` is now a project you can work in. There is nothing else to install: on your phone, open the same address in its browser and pair it the same way (or approve it from a browser you already paired). Adding it to the home screen is optional.

**You also need one agent** that is installed and signed in on that machine, for example [Claude Code](https://claude.com/product/claude-code) or [Codex CLI](https://developers.openai.com/codex/cli). `anycon agents` lists the agents the daemon found.

The public hub runs the same release as a self-hosted hub, and its free plan has one node (a machine running the daemon) per account. Its Web UI's code is served by the hub, so using that Web UI means trusting its operator ([privacy model](#privacy-model)). For anything sensitive, run your own hub or use the CLI / SDK. Its [terms](https://anycon.ai/terms) and [privacy policy](https://anycon.ai/privacy) are on anycon.ai.

### Run your own hub

```bash
docker run -d --name anycon-hub -p 8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:latest
docker logs anycon-hub    # prints a one-time admin token on first start
```

Then enter your `ANYCON_PUBLIC_URL` at the hub step of `anycon init` in step 2 (or pass it as `--hub`), and sign in with the admin token in step 3. The hub serves plain HTTP, so put a reverse proxy with TLS in front of it. [docs/deploy.md](docs/deploy.md) has configs for Caddy, nginx, Traefik, and Cloudflare Tunnel, a [compose file](docker/compose.yml), backups, and upgrades. To let people sign up on their own (email code or GitHub / Google sign-in, with per-account quotas), run it with `ANYCON_MODE=multi` ([docs/deploy.md § 9](docs/deploy.md#9-公共-hub-与-multi-模式)).

<details>
<summary>Supported platforms, image tags, and building from source</summary>

- `anycon` runs on macOS (Apple silicon and Intel), Linux (x86_64 and arm64, glibc 2.35 or newer), and Windows (x64, Windows 10 1809 or newer). The install script puts it in `~/.local/bin`. On Windows it goes to `%LOCALAPPDATA%\Programs\anycon\bin` and onto your PATH, with no administrator rights needed.
- `anycon service install` registers a launchd agent on macOS, a systemd user service on Linux, and a scheduled task on Windows that starts the daemon at logon without a console window.
- Self-update (macOS and Linux, installed with the script) downloads the release from GitHub, verifies its build provenance offline, waits until no session is running, and rolls back the binary and any database migration if the new version fails to start. It is off while running as root. An existing standalone binary without the installer's marker joins after you confirm a local `anycon update`. See [docs/spec/daemon.md § 24](docs/spec/daemon.md#24-更新检查).
- Each [GitHub release](https://github.com/anycon-ai/anycon/releases) also carries the prebuilt binaries, with checksums and build provenance.
- The hub image is built for `linux/amd64` and `linux/arm64` and tagged `<version>` (e.g. `0.4.5`), `<major>.<minor>` (`0.4`), and `latest`. Pin a version in production.
- From source: `cargo install --path crates/cli --locked` in a clone (needs a current stable Rust toolchain; on Windows also `cargo install --path crates/windows-launcher --locked` for the console-less launcher the service uses), and `docker build -f docker/hub.Dockerfile -t anycon-hub .` for the hub image.

</details>

## Features

<table>
<tr>
<td width="42%" valign="middle">

### On your phone, with no app

Open the same address in your phone's browser. It is the full Web UI on a small screen: read a session, approve a command, jot down a to-do, start a new task.

Add it to the home screen if you want an icon and push notifications when an agent needs you or has finished. On iOS, push notifications only reach web apps on the home screen.

</td>
<td width="58%" align="center">
  <img src="docs/assets/readme/en/phone.webp" width="100%" alt="Three phone screens: a finished session, a session waiting for approval of a command, and the to-do list">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### Sessions and approvals

Markdown streams in as the agent writes. Tool calls, diffs, and thinking each get their own view. Pick the model, reasoning level, and permission mode per session.

A permission request shows up as a card on every paired device. Answer it on whichever one is in your hand.

</td>
<td width="58%">
  <img src="docs/assets/readme/en/session.webp" width="100%" alt="A Claude Code session in the Web UI: the project tree on the left, and the conversation with an inline diff, tool calls, and approved requests">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### A worktree per session

Each session can work on its own branch in its own git worktree, so several agents can share one repo. The Changes tab shows the diff against the base branch, syncs with it, and follows the pull request's status.

</td>
<td width="58%">
  <img src="docs/assets/readme/en/changes.webp" width="100%" alt="The Changes tab of a session, showing the files the agent changed on its branch and the diff of one of them">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### Dev server preview

When the agent starts a dev server, open it from the session, on your laptop or your phone. The page travels through its own end-to-end encrypted tunnel to your machine. The hub never proxies it in plaintext.

</td>
<td width="58%">
  <img src="docs/assets/readme/en/preview.webp" width="100%" alt="A session with the preview panel open, showing the storefront page served by the dev server the agent started">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### Inbox and to-dos

The inbox lists everything that waits for you, across all your nodes: permission requests, plans, questions, and finished work to review. Clear it without opening a single session.

Jot down a to-do in two taps, hand it to an agent, and review the result when it comes back.

</td>
<td width="58%">
  <img src="docs/assets/readme/en/inbox.webp" width="100%" alt="The inbox with a command waiting for approval, opened next to the list, and a finished to-do waiting for review">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### Terminal, scripts, and other agents

`anycon new` streams a session into your terminal and asks for approvals right there. The [TypeScript SDK](packages/sdk) does the same from a script. `anycon mcp` lets another agent list, search, and drive your sessions. It has no tool to approve permission requests, which stay with you.

</td>
<td width="58%">
  <img src="docs/assets/readme/en/cli.webp" width="100%" alt="A terminal running anycon new against a project, with the agent's tool calls and its answer">
</td>
</tr>
</table>

**Also in the box:**

- **Twin.** Hand to-dos to Twin and it decides what to do with each one and starts sessions in the projects you allow. It can't approve permission requests, and its sessions always run with the agent's "no push, no PR" option on.
- **Rules.** Write down how you want work done ("write the failing test first"). Rules go into the system prompt of dispatched sessions. A rule an agent proposes does nothing until you confirm it.
- **Search.** Full-text search over the sessions on a node.
- **Files.** Browse a project read-only, render Markdown, and open the HTML reports an agent wrote.
- **Attachments.** Paste images for the model to see. Other files are copied into the session's working directory.
- **Projects are folders.** Create, clone, or link an existing directory from any client.
- **Several machines.** Pair as many nodes as you like and group them into spaces, such as home and work.
- **Add a device without a pairing code.** Sign in, then unlock a node with its node password, or approve the request on a device that is already paired. Run `anycon passwd` once on the machine to set the password; it also confirms loosening changes to node settings made from a paired device.
- **Web Push and email** notifications, an installable PWA, keyboard shortcuts and a command palette, English and Chinese.
- **A hub for more than one person.** `multi` mode adds self-service sign-up and per-account quotas. Admins get a console for accounts, devices, and the audit log.

```bash
anycon connect https://hub.anycon.ai --code 7K3P-Q2MX-4FWD-H8RT
anycon new --project my-app "run the tests and fix whatever fails"
```

```ts
import { connect } from '@anycon/sdk'

const node = await connect('https://hub.anycon.ai', { node: 'mac-mini' })
const session = await node.sessions.create({ project: 'my-app', agent: 'claude-code' })
for await (const ev of session.send('run the tests and fix whatever fails')) {
  if (ev.type === 'text_delta') process.stdout.write(ev.text)
  if (ev.type === 'permission') await ev.allow()
}
```

## Why not just…

**…SSH into tmux from my phone?** It works, and if a terminal is what you want, use it: Anycon has no remote shell. But you need a VPN or an open port, you type into a terminal on a phone keyboard, and nothing tells you an agent is waiting unless you build that yourself. Anycon gives you approval buttons, rendered diffs, and push notifications if you turn them on, with no inbound port on your machine.

**…use the agent vendor's cloud or app?** Cloud agents run in the vendor's sandbox: your repo is cloned into a container, dependencies are reinstalled, and your internal services are out of reach. A vendor's own remote feature covers that vendor's agent. Anycon puts every agent on your machine behind one page, and you can run the relay yourself.

**…use a desktop app with a companion mobile app?** Then every device needs an install, and the phone needs an app store. Anycon's client is a URL.

## Supported agents

| Agent | How |
|---|---|
| Claude Code | Native adapter (bidirectional `stream-json`) |
| Codex | Native adapter (`codex app-server`, `codex-cli` ≥ 0.157.0) |
| Antigravity CLI | Native adapter (`agy acp`, `[agents.antigravity]`) |
| Gemini CLI | ACP v1 adapter. Personal users migrated to Antigravity CLI on June 18, 2026. |
| OpenCode, Goose, Kimi Code, Qwen Code, Cursor, GitHub Copilot, Pi | [ACP](https://agentclientprotocol.com) v1 adapter. The command must already be on the daemon's `PATH`. Nothing is fetched with `npx` / `uvx`. |
| Any other ACP agent | `anycon config set agents.acp.<name>.command "<command>"` |

Installed agents are picked up automatically. Turn one off with `anycon config set agents.<id>.enabled false` (`agents.acp.<id>.enabled` for a generic ACP agent). Planned next: custom agents registered as nodes through the SDK. See the [roadmap](docs/roadmap.md).

## Trade-offs

- **No isolation.** Agents run as your user on your machine. Workspace boundaries rely on the agent's own permission prompts, not an OS sandbox.
- **Your machine has to stay on**, and keeping it online and backed up is up to you.
- **The model API still sees your context.** The Claude Code on your machine still sends prompts to its provider. Anycon doesn't change that.

**Not in scope:** terminals and remote shells, editors, issue tracking, team collaboration.

## Privacy model

<p align="center">
  <img src="docs/assets/readme/en/privacy.webp" width="100%" alt="Diagram: a Noise end-to-end encrypted channel runs between your devices (CLI, SDK, Web UI) and your machine (the daemon), passing through the hub. The hub routes ciphertext and sees metadata: which device talks to which, when, how many bytes, and account-level data such as device names and account identifiers. Session history is stored on your machine, where agents run as your user. An arrow points from the hub to the Web UI: the Web UI's code is served by the hub, so using it means trusting that hub's operator, while the CLI and SDK are code you installed yourself">
</p>

- Session history is stored **on your machine** (the daemon), never on the hub. The daemon and every client talk over **Noise end-to-end encryption**. The hub sees metadata: which device talks to which, when, and how many bytes, plus account-level data like device names and account identifiers. The byte count of a compressed message also reflects how compressible its content is.
- **The Web UI's code is served by the hub.** A malicious or compromised hub could serve modified JavaScript and read keys and plaintext in your browser. Using the Web UI therefore means trusting the operator of that hub. For sensitive use, **self-host the hub**, or use the **CLI / SDK**, whose code you install yourself. Local direct connection (off by default) only changes where a node's traffic flows from a browser on the same machine; the Web UI's code still comes from the hub.
- **A judgement backend is used only if you configure one.** Once configured, Twin and rule extraction send to-do items, rules and session excerpts to it. With an `api` backend the daemon sends them over HTTPS straight to the model service you configured, not through the hub. With an `agent` backend your local agent CLI sends them to its own model service.
- **Mirroring is used only if you set up a connection.** Once you do, a session on the node that has the project can use an agent on another node: the files the session reads, command output and your messages enter the agent process on that node and are sent to the model provider under its login. That agent can read files in the session's working directory (except inside `.git`), and the git history of its current commit, without approval; writing files and running commands are approved according to the session's permission mode. One mode, Auto, lets that agent's own reviewer approve commands instead of you; it exists only on links where you switched on trust in the other node's reviewer (off by default), and this node cannot verify what the reviewer did. A flow can use such an agent for a role too; a run then opens many of these sessions by itself. Traffic between the two nodes stays end-to-end encrypted, and the hub sees only metadata.
- **Starting a flow lets the daemon run agents and create checkpoint commits in the run’s worktree while you are away.** Declared outputs can enter later agents’ prompts. The daemon itself does not push. A role’s agent can run without the push and pull-request guardrail only when the start request explicitly sets `no_push: false` for that role. The hub sees only metadata for encrypted flow traffic. A `flow_waiting` notification adds only its category and the opaque `todo_<id>`. [Flow specification](docs/spec/daemon.md#30-流程).
- **Flows can run check commands defined on the machine and call the node’s judge backend.** A `check` step runs a command that only the machine’s owner can define, on the node’s own machine. It runs as the daemon’s user, outside the agent’s permission approvals and sandbox, and may execute tests an agent has just written. If another node’s owner turns on remote checks at that machine (off by default), a `check` step can run there instead: that node runs its own command on the run’s code, which is sent to it over the encrypted channel. A `judge` step and flow drafting send the to-do’s text, referenced step outputs or your description to the judge backend configured on the node; with an `api` backend the daemon sends them directly to that model service, not through the hub. [Privacy model](docs/privacy.md).

These are the key points. The full text is in [docs/privacy.md](docs/privacy.md): what accounts hold, what a hub's admins can see and do, what the browser stores, pairing codes, dev server previews, which node settings a paired device can change, who the daemon contacts to check for and install updates, and the exact limits on MCP, to-dos, flows, rules, Twin, Twin links, mirroring, and remote checks. The threat model is in [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) and [SECURITY.md](SECURITY.md).

## Documentation

| | |
|---|---|
| [Architecture](docs/architecture.md) | Components, data ownership, encryption, workspaces |
| [Protocol](docs/protocol.md) | Envelopes, pairing handshake, JSON-RPC methods, offline behavior |
| [Specs](docs/spec/) | What the daemon, hub, Web UI, CLI, and SDK do in detail |
| [Deployment](docs/deploy.md) | Self-hosting, reverse proxies, backups, upgrades |
| [Privacy model](docs/privacy.md) | What the hub, its operator, your devices, and agents can see and do |
| [Decisions](docs/decisions.md) | Architecture decision records |
| [Roadmap](docs/roadmap.md) | What has shipped and what's next |
| [Changelog](CHANGELOG.md) | What changed in each release |

The design docs are in Chinese for now.

## Development

Toolchain versions are pinned in [`mise.toml`](mise.toml) (Rust, bun, Node, just).

```bash
bun install
just gen-wasm && bun run --cwd web build   # first time: Noise wasm + Web UI (embedded into the hub)
just dev     # hub :8900 + daemon (mock agent) + Web dev server :5173
just test    # Rust + TypeScript tests
just lint    # fmt, clippy, oxlint, typecheck
just e2e     # Playwright against a real hub + daemon + Web UI
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the dev loop, conventions, and where help is most welcome. The protocol and APIs may still change between minor versions. Please report bugs and rough edges in [issues](https://github.com/anycon-ai/anycon/issues), and send security problems to the channel in [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE)
