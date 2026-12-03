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
| macOS (Homebrew)     | `brew install anycon-ai/tap/anycon`                                                         |
| macOS, Linux         | `curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh \| sh`  |
| Windows (PowerShell) | `irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 \| iex`       |

**2. Connect it to the hub and start it.**

```bash
anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes
anycon service install    # starts the daemon now and at login; `anycon daemon` runs it in the foreground instead
anycon pair               # prints a 16-character pairing code and a link (--qr draws a QR code)
```

**3. Open [hub.anycon.ai](https://hub.anycon.ai)** in a browser, sign in with your email address, and enter the pairing code. Every folder under `~/anycon/` is now a project you can work in. There is nothing else to install: on your phone, open the same address in its browser and pair it the same way (or approve it from a browser you already paired). Adding it to the home screen is optional.

**You also need one agent** that is installed and signed in on that machine, for example [Claude Code](https://claude.com/product/claude-code) or [Codex CLI](https://developers.openai.com/codex/cli). `anycon agents` lists the agents the daemon found.

The public hub runs the same release as a self-hosted hub, and its free plan has one node (a machine running the daemon) per account. Its Web UI's code is served by the hub, so using that Web UI means trusting its operator ([privacy model](#privacy-model)). For anything sensitive, run your own hub or use the CLI / SDK. Its [terms](https://anycon.ai/terms) and [privacy policy](https://anycon.ai/privacy) are on anycon.ai.

### Run your own hub

```bash
docker run -d --name anycon-hub -p 8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:latest
docker logs anycon-hub    # prints a one-time admin token on first start
```

Then use your `ANYCON_PUBLIC_URL` as `--hub` in step 2, and sign in with the admin token in step 3. The hub serves plain HTTP, so put a reverse proxy with TLS in front of it. [docs/deploy.md](docs/deploy.md) has configs for Caddy, nginx, Traefik, and Cloudflare Tunnel, a [compose file](docker/compose.yml), backups, and upgrades. To let people sign up on their own (email code or GitHub / Google sign-in, with per-account quotas), run it with `ANYCON_MODE=multi` ([docs/deploy.md § 9](docs/deploy.md#9-公共-hub-与-multi-模式)).

<details>
<summary>Supported platforms, image tags, and building from source</summary>

- `anycon` runs on macOS (Apple silicon and Intel), Linux (x86_64 and arm64, glibc 2.35 or newer), and Windows (x64, Windows 10 1809 or newer). The install script puts it in `~/.local/bin`. On Windows it goes to `%LOCALAPPDATA%\Programs\anycon\bin` and onto your PATH, with no administrator rights needed.
- `anycon service install` registers a launchd agent on macOS, a systemd user service on Linux, and a scheduled task on Windows that starts the daemon at logon without a console window.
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

- To find terminal sessions, the daemon scans a bounded portion of local Claude Code session files to check the project directory and extract available titles and short previews. For Codex and ACP, local query processes started by the daemon return titles and, for Codex, an excerpt from the first user message when available. The original records stay on the node. The daemon keeps titles and previews out of its logs. Remote requests from paired devices use end-to-end encrypted Noise, and the hub sees only transport metadata. The local CLI receives results through the OS-protected local socket or Windows named pipe, without pairing or Noise.
- Claude Code file checkpoints are enabled by default. The agent stores pre-edit file copies in its local configuration directory and controls their retention. Anycon does not transfer these backups or include them in ZIP exports. Turn off **File checkpoints** in the session settings, or set `agents.claude-code.default_options.file_checkpoints = false` in the node configuration to change the default. When it is off, Anycon omits `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING` from the Claude Code processes it launches. Claude Code still creates backups if its own `settings.json` enables them. Turning it off leaves existing backups in place.
- Session history is stored **on your machine** (the daemon), never on the hub.
- The daemon and every client talk over **Noise end-to-end encryption**. The hub sees metadata: which device talks to which, when, and how many bytes, plus account-level data like device names and account identifiers.
- **The Web UI's code is served by the hub.** A malicious or compromised hub could serve modified JavaScript and read keys and plaintext in your browser. Using the Web UI therefore means trusting the operator of that hub. For sensitive use, **self-host the hub**, or use the **CLI / SDK**, whose code you install yourself.
- Pairing codes are generated on the daemon and never sent to the hub. The default 16-character code holds up against offline guessing even by a malicious hub.
- **Dev server previews** run on a separate domain and travel through their own Noise tunnel to the daemon. The hub sees that a preview is open and how much traffic it carries, not the pages. The preview loader is also served by the hub, so the same trust caveat as the Web UI applies.
- **A paired device can change most node settings; loosening one needs the node password.** Tightening is free. Loosening (and adding or replacing an `api` judgement backend, which sends content to the model service you name) needs the node password, which must be set on the machine with `anycon passwd`; a remotely set password does not count. Allowing a preview port is the one loosening that needs no password, because a paired device can already reach local services through an agent. The agent command and environment, the hub address, the update check, the workspace roots and the enrollment settings stay machine-only. This is not a sandbox: a paired device can still drive an agent with a shell, which can edit `config.toml`, and a password typed in the Web UI is visible to the code the hub serves. See [docs/privacy.md](docs/privacy.md).
- **What agents can do through Anycon is limited by guardrails, not isolation.** `anycon mcp`, to-dos, rules, and Twin each restrict what an agent may do (none of them can approve a permission request), but an agent with a shell can work around most of those limits.
- **The daemon checks anycon.ai daily by default.** The server sees your IP address, time, version, OS and architecture. The request carries no account, device, node or installation identifier. Local `anycon update` can check explicitly even when scheduled checks are off.
- **Installing an update contacts GitHub.** Automatic installation is off by default. Enabled automatic and permitted manual installs contact GitHub and its download hosts, which see your IP address, time and requested version. Verification trusts the repository’s release workflow and people who can change it or push release tags, GitHub Actions OIDC, and Sigstore public-good. A compromised anycon.ai can hide updates or induce an attempt to download a claimed release. With automatic installation on it can trigger a real, verified newer release. With `remote = true` a compromised paired device can install the latest stable release known to the node. The update request uses the existing check result. These update entry points install only verified, newer versions. The node settings API does not let paired devices change `auto`, `remote` or `check`. A paired device can open a session and ask an agent to run commands as the node user, as described in [architecture.md § 5.6](docs/architecture.md#56-威胁模型). Verification uses embedded trust roots offline and does not contact Rekor or refresh roots over the network.

The full text is in [docs/privacy.md](docs/privacy.md): what accounts hold, what a hub's admins can see and do, what the browser stores, and the exact limits on MCP, to-dos, rules, Twin, and Twin links. The threat model is in [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) and [SECURITY.md](SECURITY.md).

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
