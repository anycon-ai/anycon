<h1 align="center">
  <a href="https://anycon.ai/"><img src="docs/assets/readme/en/banner.webp" width="100%" alt="Use Anycon in your phone’s browser to remotely control multiple coding agents running on a Mac mini and a Windows laptop."></a>
</h1>

**Anycon lets you remotely control multiple coding agents across machines from one browser.** Run Claude Code, Codex and [other agents](#supported-agents) in parallel on your own machines. Start tasks from your browser and handle approvals, questions and reviews in one inbox on your laptop or phone.

Open source · Self-hostable · End-to-end encrypted [session traffic](#privacy-model)

<p align="center">
  <a href="#quick-start"><strong>Quick start</strong></a> ·
  <a href="https://anycon.ai/#demo">Watch demos</a> ·
  <a href="https://anycon.ai/docs/">Docs</a> ·
  <a href="https://x.com/Anyconai">Follow on X</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/anycon-ai/anycon/releases"><img src="https://img.shields.io/github/v/release/anycon-ai/anycon?label=release&color=2563eb" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-2563eb" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux%20%7C%20Windows-555" alt="Runs on macOS, Linux, and Windows">
</p>

## Two machines, one inbox

An invoice total is off by a cent. Ask Claude Code on your Mac mini to track down the rounding bug. Meanwhile, assign Codex on your Windows PC a separate task to add CSV export to the orders page.

Open **[Inbox](https://anycon.ai/docs/inbox-todos/)** on your phone. Check the test command from Claude Code and tap **Allow** to run it once. While the tests run on the Mac, open the diff from Codex and check how it handles commas in customer names.

<p align="center">
  <a href="https://anycon.ai/#demo"><img src="docs/assets/readme/en/multi-machine.webp" width="100%" alt="In the Anycon demo, Claude Code on mac-mini needs approval to run tests and Codex on windows-pc has a CSV export ready to review."></a><br>
  <sub><a href="https://anycon.ai/#demo">Watch the multi-machine demo</a> · <a href="docs/assets/readme/en/hero.webp">See a phone approval</a></sub>
</p>

## Why Anycon

- **See all your projects together.** Pair each machine with the same browser. The sidebar shows projects and sessions across machines. [Spaces](https://anycon.ai/docs/spaces/) let you group them by home or work.
- **Keep your setup.** Agents use the subscriptions, tools and databases already on each machine. Sessions keep running when you close the browser.
- **Connect from a phone or laptop.** Each machine connects out to the hub. No mobile app, VPN, public IP or port forwarding required.

Keep the machines running your agents awake and online. For OS dialogs, login after a restart or apps that need the full desktop, [plan a fallback](https://anycon.ai/docs/#before-you-leave-home).

## Quick start

Install and sign in to a supported agent on your computer first. These steps use the [public hub](https://hub.anycon.ai). You can also [host your own](#run-your-own-hub).

**1. Install Anycon** on the computer that runs your agents.

macOS or Linux

```sh
curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh | sh
```

Windows PowerShell

```powershell
irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 | iex
```

On macOS and Linux the script installs to `~/.local/bin`. If necessary, run `export PATH="$HOME/.local/bin:$PATH"` in your shell. On Windows, open a new PowerShell window after installation.

**2. Start the daemon and get a pairing code.**

```bash
anycon init
```

Press Enter to accept the public hub, workspace (`~/anycon`), and machine name, or enter your own values. Choose to start the daemon now and at login, then pair a browser. Run `anycon pair` for a fresh code or `anycon agents` to check which agents the daemon found.

**3. Open [hub.anycon.ai](https://hub.anycon.ai)** on your laptop or phone, sign in by email, and enter the 16-character code. Pick a project under your workspace, clone a repo, or link an existing folder.

**4. Check the permission mode before sending.** New sessions and manually dispatched to-dos preselect the last-used or default mode. If the node allows it, that can include Codex **Full Access**. A preselected dangerous mode shows a warning. You only get a confirmation prompt when you switch to it manually. To review file edits and commands first, try Claude Code with **Always Ask**.

Ask **“Which tests cover this project’s main feature? Show me how to run them.”**

**Add a second machine.** Repeat steps 1 and 2 on the other machine using the same hub. In your browser, open the node menu at the top of the sidebar, choose **Pair another node** and enter the new code. Check both machines in that menu to see their projects and requests together. [Multi-machine setup](https://anycon.ai/docs/spaces/)

Workspace on an external drive? While it’s disconnected, you can still work on projects on other drives. If the workspace root is unavailable, [temporary sessions](https://anycon.ai/docs/projects/#temporary-sessions) use `~/.anycon-scratch/` by default. You can’t turn those sessions directly into projects. Reconnect the drive and its projects reappear automatically.

[Try a walkthrough with a reproducible bug](https://anycon.ai/blog/anycon-from-zero/) · [Troubleshoot setup](https://anycon.ai/docs/troubleshooting/)

The public hub's free plan includes two nodes (machines running the daemon) and up to ten devices including those nodes. Using the Web UI means trusting the hub that serves it. Read the [privacy model](#privacy-model), [terms](https://anycon.ai/terms/), and [privacy policy](https://anycon.ai/privacy/).

<details>
<summary>Updates and scripted setup</summary>

On macOS and Linux, script installations support `anycon update`, **Update now** in node settings, and automatic installation with `anycon config set update.auto true`. If you use Homebrew (`brew install anycon-ai/tap/anycon`), use `brew upgrade anycon`. Windows installations and source builds do not self-update.

To skip the wizard, run these commands on the machine that runs your agents. Use `anycon daemon` to run in the foreground instead of installing a service. `anycon pair --qr` displays a QR code.

```bash
anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes
anycon service install
anycon pair
```

</details>

## Review changes from your browser

**Try the change before you merge it.** Ask the agent to start the dev server on its machine. In the same session, open [Preview](https://anycon.ai/docs/preview/) and select its port. Try the page, then open [Changes](https://anycon.ai/docs/worktrees/) to inspect the diff against the base branch. Each session can have its own Git worktree, so several agents can work on the same repo.

Expand a group of tool steps to see individual commands and their approvals. Open a screenshot and tap the area you want to inspect at actual size.

Pair your phone and enable push notifications to hear when an agent needs you. On iOS, add the Web UI to your home screen first.

<p align="center">
  <img src="docs/assets/readme/en/preview.webp" width="86%" alt="A browser preview of the storefront running on the developer’s computer, opened from the session.">
</p>

## Meet Twin

**Give Twin your Monday maintenance list.** Schedule a repeating to-do to check for dependency updates and run the tests. Twin can start a Claude Code session in a separate Git worktree, ask which version you want, or wait. Its run history explains the decision.

You choose the projects, concurrency, and daily dispatch limit. **Twin cannot approve permissions.** It needs an agent with the “No push, no pull request” option. Currently, that means local Claude Code.

<p align="center">
  <img src="docs/assets/readme/en/mobile.webp" width="100%" alt="Twin starts a rate limit task and asks which SDK version to target. You answer in Inbox and review the code in Changes.">
</p>

<details>
<summary>Set up Twin and write your first rule</summary>

1. Open the node menu at the top of the sidebar and select **Manage nodes**. In your node’s settings, open **Twin** and choose a model for **Triage**. You can use a local agent such as Claude Code or configure a model API. To set the node password for changing backends from the browser, run `anycon passwd` on the machine.
2. Choose a Git project with at least one commit, select Claude Code for the sessions, and set concurrency and daily dispatch limits. The first time you select **Save scope**, Twin previews its plan. This uses one model call and starts no sessions. Review the plan before enabling Twin.
3. On a to-do, select **Give to Twin**. For recurring work, set a repeat schedule and assign each copy to Twin. Answer questions and review completed work in **Inbox**.

[Rules](https://anycon.ai/docs/rules/) guide dispatched sessions. Try “Write a failing regression test before changing the implementation.” Confirm agent suggestions before they take effect. Rules grant no permissions. [Twin guide](https://anycon.ai/docs/twin/)

</details>

## Multi-agent flows

**Claude Code builds. Codex reviews. You decide.**

Suppose you're adding CSV export for orders. You approve the plan. Codex spots a problem with quotes in customer names and sends the item back to Claude Code. The next round adds a fix and a regression test. You review the combined diff.

<p align="center">
  <img src="docs/assets/readme/en/flow.webp" width="100%" alt="An example flow for CSV export. After plan approval, Claude Code builds, Codex requests a fix, and the change returns for your review.">
</p>

To start a run, open a to-do and choose **Let an agent handle it → Plan, build, review**. Set a dispatch limit and check push permissions for each role. With local Codex, you must explicitly accept that it can push and open pull requests. The daemon makes checkpoint commits on the run branch, so Git needs an initial commit and a configured author.

Want to add a test? In **Twin → Flows**, find the built-in template, select **New from this**, and use **+** between steps to insert a check. Define its command on the node first. You can also [customize a flow](https://anycon.ai/docs/flows/) to run steps in parallel or branch on test results.

## Work across machines

**Build on your Mac. Test on Linux.** Add a remote check to a flow. The Mac sends the checkpoint to a linked Linux node, which runs its own test command in a temporary worktree and returns the result and the tail of the output.

<p align="center">
  <img src="docs/assets/readme/en/machines.webp" width="100%" alt="Remote check example. The Mac sends a checkpoint to Linux. Linux tests it and sends results back to the Mac.">
</p>

[Remote checks](https://anycon.ai/blog/two-machines-one-crew/) require explicit setup on the test machine. **Checks run outside agent approvals and sandboxing.** Both nodes must be on the same hub and account. The public hub's free plan covers two nodes.

If your checkout is on Linux and Claude Code is signed in on your Mac, [mirroring](https://anycon.ai/docs/mirror/) lets the Mac’s agent use file and command tools on Linux. The agent receives what it reads and the command output. [Review the privacy implications](#privacy-model).

## Supported agents

| Agent | How |
|---|---|
| Claude Code | Native adapter (bidirectional `stream-json`) |
| Codex | Native adapter (`codex app-server`, `codex-cli` ≥ 0.157.0) |
| Antigravity CLI | Native adapter (`agy acp`, `[agents.antigravity]`) |
| Gemini CLI | ACP v1 adapter |
| OpenCode, Goose, Kimi Code, Qwen Code, Cursor, GitHub Copilot, Pi | [ACP](https://agentclientprotocol.com) v1 adapter. The command must already be on the daemon's `PATH`. Nothing is fetched with `npx` / `uvx`. |
| Any other ACP agent | `anycon config set agents.acp.<name>.command "<command>"` |

Installed agents are picked up automatically. Turn one off with `anycon config set agents.<id>.enabled false` (`agents.acp.<id>.enabled` for a generic ACP agent). See the [roadmap](docs/roadmap.md) for development plans.

## Trade-offs

- **Agents run as your user.** Anycon relies on agent permissions and provides no OS sandbox.
- **Your machine has to stay on**, and keeping it online and backed up is up to you.
- **Model providers still receive context** from the agents you run.

Use your existing tools for editing, remote shells, issue tracking, and team collaboration.

## Privacy model

Your browser and the daemon connect outbound to the hub. Noise encrypts session traffic end to end. **Session history stays on your machine.** The hub routes ciphertext and sees metadata such as device identifiers, timing, and message sizes.

**The hub also serves the Web UI.** A compromised hub could deliver JavaScript that reads your keys and session content. For sensitive projects, [self-host](#run-your-own-hub) or use the CLI or SDK you install yourself. The agents and any configured judgment backend can still send context to their model providers.

<details>
<summary>Data flow diagram and permissions for Twin, mirroring, and flows</summary>

<p align="center">
  <img src="docs/assets/readme/en/privacy.webp" width="100%" alt="Diagram: a Noise end-to-end encrypted channel runs between your devices (CLI, SDK, Web UI) and your machine (the daemon), passing through the hub. The hub routes ciphertext and sees metadata: which device talks to which, when, how many bytes, and account-level data such as device names and account identifiers. Session history is stored on your machine, where agents run as your user. An arrow points from the hub to the Web UI: the Web UI's code is served by the hub, so using it means trusting that hub's operator, while the CLI and SDK are code you installed yourself">
</p>

- Session history is stored **on your machine** (the daemon), never on the hub. The daemon and every client talk over **Noise end-to-end encryption**. The hub sees metadata: which device talks to which, when, and how many bytes, plus account-level data like device names and account identifiers. The byte count of a compressed message also reflects how compressible its content is.
- **[Integration plugins](docs/spec/integrations.md) run as your OS user.** Install only code you trust. Local credentials rely on OS file permissions. Platforms receive the notifications and replies you send. With TLS passthrough your node must be online. If you opt into hosted reception, the separate receiver can read complete webhooks and use the incoming verification secrets even while your node is online. It queues encrypted copies until the node acknowledges them or 48 hours elapse. Session encryption does not cover third-party webhooks.
- **The Web UI's code is served by the hub.** A malicious or compromised hub could serve modified JavaScript and read keys and plaintext in your browser. Using the Web UI therefore means trusting the operator of that hub. For sensitive use, **self-host the hub**, or use the **CLI / SDK**, whose code you install yourself. Local direct connection (off by default) only changes where a node's traffic flows from a browser on the same machine; the Web UI's code still comes from the hub.
- **A judgement backend is used only if you configure one.** Once configured, Twin and rule extraction send to-do items, rules and session excerpts to it. With an `api` backend the daemon sends them over HTTPS straight to the model service you configured, not through the hub. With an `agent` backend your local agent CLI sends them to its own model service.
- **Mirroring is used only if you set up a connection.** Once you do, a session on the node that has the project can use an agent on another node: the files the session reads, command output and your messages enter the agent process on that node and are sent to the model provider under its login. That agent can read files in the session's working directory (except inside `.git`), and the git history of its current commit, without approval; writing files and running commands are approved according to the session's permission mode. One mode, Auto, lets that agent's own reviewer approve commands instead of you; it exists only on links where you switched on trust in the other node's reviewer (off by default), and this node cannot verify what the reviewer did. A flow can use such an agent for a role too; a run then opens many of these sessions by itself. Traffic between the two nodes stays end-to-end encrypted, and the hub sees only metadata.
- **Starting a flow lets the daemon run agents and create checkpoint commits in the run’s worktree while you are away.** Declared outputs can enter later agents’ prompts. The daemon itself does not push. A role’s agent can run without the push and pull-request guardrail only when the start request explicitly sets `no_push: false` for that role. The hub sees only metadata for encrypted flow traffic. A `flow_waiting` notification adds only its category and the opaque `todo_<id>`. [Flow specification](docs/spec/daemon.md#30-流程).
- **An agent in a session can hand a to-do to another agent or start a flow run when you ask it to in that session.** The node accepts `anycon todo run` and `anycon flow run` from inside a session only while a turn that a person’s message started is in progress, records it as that person acting through the session, and refuses modes that skip approvals. It cannot tell what you asked for; what stops an unwanted run is that session’s own approval of the command. This is a guard rail, not a boundary. anycon adds no instructions to your sessions for this: the text it writes for agents is listed in [the specification](docs/spec/daemon.md#31-anycon-写给-agent-的文字).
- **Flows can run check commands defined on the machine and call the node’s judge backend.** A `check` step runs a command that only the machine’s owner can define, on the node’s own machine. It runs as the daemon’s user, outside the agent’s permission approvals and sandbox, and may execute tests an agent has just written. If another node’s owner turns on remote checks at that machine (off by default), a `check` step can run there instead: that node runs its own command on the run’s code, which is sent to it over the encrypted channel. A `judge` step and flow drafting send the to-do’s text, referenced step outputs, the changes you asked for in a rework run, or your description to the judge backend configured on the node; with an `api` backend the daemon sends them directly to that model service, not through the hub. [Privacy model](docs/privacy.md).

These are the key points. The full text is in [docs/privacy.md](docs/privacy.md): what accounts hold, what a hub's admins can see and do, what the browser stores, pairing codes, dev server previews, which node settings a paired device can change, who the daemon contacts to check for and install updates, and the exact limits on MCP, to-dos, flows, rules, Twin, Twin links, mirroring, and remote checks. The threat model is in [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) and [SECURITY.md](SECURITY.md).

</details>

[Full privacy model](docs/privacy.md) · [Security policy](SECURITY.md)

### Run your own hub

```bash
docker run -d --name anycon-hub -p 127.0.0.1:8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:2027.1.0
docker logs anycon-hub
```

The hub prints the admin token once on first start. This example uses a TLS reverse proxy on the same host as the hub. Enter your `ANYCON_PUBLIC_URL` during `anycon init` and sign in with the admin token. See the [self-hosting guide](https://anycon.ai/docs/self-host/) for proxy settings and [deployment notes](docs/deploy.md) for backups, upgrades, and multi-user mode.

<details>
<summary>Supported platforms, image tags, and building from source</summary>

- `anycon` runs on macOS (Apple silicon and Intel), Linux (x86_64 and arm64, glibc 2.35 or newer), and Windows (x64, Windows 10 1809 or newer). The install script puts it in `~/.local/bin`. On Windows it goes to `%LOCALAPPDATA%\Programs\anycon\bin` and onto your PATH, with no administrator rights needed.
- `anycon service install` registers a launchd agent on macOS, a systemd user service on Linux, and a scheduled task on Windows that starts the daemon at logon without a console window.
- Self-update (macOS and Linux, installed with the script) downloads the release from GitHub, verifies its build provenance offline, waits until no session is running, and rolls back the binary and any database migration if the new version fails to start. It is off while running as root. An existing standalone binary without the installer's marker joins after you confirm a local `anycon update`. See [docs/spec/daemon.md § 24](docs/spec/daemon.md#24-更新检查).
- Each [GitHub release](https://github.com/anycon-ai/anycon/releases) also carries the prebuilt binaries, with checksums and build provenance.
- The hub image is built for `linux/amd64` and `linux/arm64` and tagged `<version>` and `latest`. Pin a version in production. After 0.6.8 the hub, together with its web app, has its own version: `<year>.<month>.<n>`, such as `2027.1.0`. It can't be compared with the version of `anycon`; each hub release says which versions of `anycon` it works with.
- From source: `cargo install --path crates/cli --locked` in a clone (needs a current stable Rust toolchain; on Windows also `cargo install --path crates/windows-launcher --locked` for the console-less launcher the service uses), and `docker build -f docker/hub.Dockerfile -t anycon-hub .` for the hub image.

</details>

## Documentation

[Connect GitHub, GitLab, Feishu and Telegram](docs/integrations.md) (Chinese) · [Plugin protocol](docs/spec/integration-plugins.md) (Chinese)

[User guides](https://anycon.ai/docs/) · [CLI](https://anycon.ai/docs/cli/) · [TypeScript SDK](packages/sdk) · Changelog: [anycon](CHANGELOG.md), [hub and web app](CHANGELOG-hub.md) · [Roadmap](docs/roadmap.md)

<details>
<summary>More screenshots and features</summary>

<table>
<tr>
<td width="50%"><strong>Sessions and approvals</strong><br><img src="docs/assets/readme/en/session.webp" width="100%" alt="A Claude Code session in the Web UI: the project tree on the left, and the conversation with an inline diff, tool calls, and approved requests"></td>
<td width="50%"><strong>Worktrees and diffs</strong><br><img src="docs/assets/readme/en/changes.webp" width="100%" alt="The Changes tab of a session, showing the files the agent changed on its branch and the diff of one of them"></td>
</tr>
<tr>
<td width="50%"><strong>Inbox and to-dos</strong><br><img src="docs/assets/readme/en/inbox.webp" width="100%" alt="The inbox with a command waiting for approval, opened next to the list, and a finished to-do waiting for review"></td>
<td width="50%"><strong>CLI</strong><br><img src="docs/assets/readme/en/cli.webp" width="100%" alt="A terminal running anycon new against a project, with the agent's tool calls and its answer"></td>
</tr>
</table>

Search sessions, browse project files, attach images, and group nodes into spaces. The CLI and SDK can drive sessions. The MCP server lets other agents search and use sessions but provides no approval tool.

</details>

<details>
<summary>CLI and SDK examples</summary>

Run `anycon pair` on your node to get a fresh pairing code. On another computer, run the commands below with that code and your project name in place of `my-app`.

```bash
anycon connect https://hub.anycon.ai --code 7K3P-Q2MX-4FWD-H8RT
anycon new --agent claude-code --project my-app "run the tests and fix whatever fails"
```

With the [TypeScript SDK](packages/sdk) already paired, list the built-in templates and your saved flows alongside their maximum dispatch counts. Replace `mac-mini` with your node name.

```ts
import { connect } from '@anycon/sdk'

const node = await connect('https://hub.anycon.ai', { node: 'mac-mini' })
try {
  if ((await node.info()).capabilities.flow) {
    const { flows } = await node.flows.list()
    for (const flow of flows) console.log(flow.name, flow.bounds.max_dispatches)
  }
} finally {
  await node.close()
}
```

</details>

<details>
<summary>Architecture, protocol, and development commands</summary>

[Architecture](docs/architecture.md) · [Protocol](docs/protocol.md) · [Specs](docs/spec/) · [Deployment](docs/deploy.md) · [Decisions](docs/decisions.md)

The design docs are in Chinese.

Toolchain versions are pinned in [`mise.toml`](mise.toml) (Rust, bun, Node, just).

```bash
bun install
just gen-wasm && bun run --cwd web build   # first time: Noise wasm + Web UI (embedded into the hub)
just dev     # hub :8900 + daemon (mock agent) + Web dev server :5173
just test    # Rust + TypeScript tests
just lint    # fmt, clippy, oxlint, typecheck
just e2e     # Playwright against a real hub + daemon + Web UI
```

</details>

## Join the Anycon community

- **Star this repository** if Anycon helps you get away from your desk.
- [Follow @Anyconai on X](https://x.com/Anyconai) for demos and release news.
- [Report a bug or request a feature](https://github.com/anycon-ai/anycon/issues). For security issues, use the [private reporting channel](SECURITY.md).
- [Contribute to Anycon](CONTRIBUTING.md). The protocol and APIs may still change between minor versions.

## License

[Apache-2.0](LICENSE)
