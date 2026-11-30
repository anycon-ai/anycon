<p align="center">
  <img src="web/public/logo.svg" width="88" alt="">
</p>

<h1 align="center">Anycon</h1>

<p align="center">
  coding agent 跑在你自己的机器上，从任何地方和它对话。
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/status-v0.2-orange" alt="Status: v0.2">
  <a href="README.md">English</a>
</p>

---

Anycon 把跑 AI agent 的那台机器（家里的 Mac mini、工作站、服务器）接到一个叫 **hub** 的小中继上，然后你可以从浏览器、手机、终端或脚本，在任何地方驱动这些 agent。机器主动出站连 hub：不需要公网 IP，不需要 VPN，不需要端口转发。

```
     your machine                       hub                             clients
┌───────────────────┐             ┌──────────────┐                  ┌──────────────┐
│ anycon daemon     │  outbound   │ anycon-hub   │   HTTPS / WS     │ Web UI / PWA │
│ ├ Claude Code     │ ──────────► │ relays       │ ◄─────────────── │ anycon CLI   │
│ └ Codex, …        │             │ ciphertext   │                  │ TS SDK       │
└───────────────────┘             └──────────────┘                  └──────────────┘
          ▲                                                                 ▲
          └───────────────── end-to-end encrypted (Noise) ──────────────────┘
```

## 为什么

厂商的云端 agent 跑在厂商的沙箱里：代码克隆进容器，依赖重装，内网服务够不到。Anycon 让 agent 留在**你自己的**机器上——本地数据库、GPU、凭据、装好的工具都在——外面只是一条线。

- **自建优先**。hub 就是一个容器加一个 SQLite 文件，没有外部依赖
- **hub 只看到元数据**。会话历史在你的机器上；客户端和 daemon 之间是 Noise 端到端加密，hub 只转发密文、只看到元数据（唯一的大例外见[隐私模型](#隐私模型)）
- **agent 无关**。Claude Code、Codex 开箱即用，其它 agent 通过 adapter 接口接入
- **文件夹即项目**。workspace 目录下每个文件夹就是一个项目；在任何客户端都能新建、克隆，或者关联机器上已有的目录
- **真正的编码工作流**。每个会话可以有自己的 git worktree 和分支：看 diff、同步 base、审批权限请求、让 agent 提交和开 PR——这些都在你的机器上做
- **协议优先**。Web UI、CLI、SDK 走同一套公开协议

代价也说清楚：

- **没有隔离**。agent 以你的用户身份跑在你的机器上，workspace 边界靠 agent 自己的权限审批，不是 OS 级沙箱
- **机器要常开**，联网、备份都是你的事
- **模型 API 照样看得到上下文**。你机器上的 Claude Code 依然把提示发给它的模型提供方，Anycon 不改变这一点

**不做**：终端和远程 shell、编辑器、issue 跟踪、团队协作。dev server 预览走端到端加密的隧道，不经 hub 明文反代（见隐私模型）。

## 快速开始

hub 需要 Docker。`anycon`（daemon 和 CLI 是同一个二进制）支持 macOS（Apple 芯片和 Intel）、Linux（x86_64 和 arm64，glibc 2.35 及以上）和 Windows（x64，Windows 10 1809 及以上）。

**还不想自己跑 hub？** 用 [hub.anycon.ai](https://hub.anycon.ai) 上的公共 hub：用邮箱登录，然后直接做第 2 步，`--hub` 填 `https://hub.anycon.ai`。免费套餐每个账号一个节点（一台运行 daemon 的机器）。它跑的是和自建 hub 相同的 release，但 Web UI 的代码由 hub 下发，用它的 Web UI 就是信任它的运营者（[隐私模型](#隐私模型)）。隐私敏感的使用请自建 hub，或者用 CLI / SDK。它的[服务条款](https://anycon.ai/zh/terms)和[隐私政策](https://anycon.ai/zh/privacy)在 anycon.ai 上。

**1. 启动 hub**（可以和 agent 在同一台机器上，也可以放在两边都能访问的任何地方）

```bash
docker run -d --name anycon-hub -p 8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:latest
docker logs anycon-hub    # 首次启动会打印一次管理员 token
```

想让别人自助注册（邮箱验证码或 GitHub / Google 登录，带配额）？用 `ANYCON_MODE=multi`，见 [docs/deploy.md § 9](docs/deploy.md#9-公共-hub-与-multi-模式)。

镜像有 `linux/amd64` 和 `linux/arm64` 两种架构，标签是 `<版本>`（如 `0.1.0`）、`<主>.<次>`（`0.1`）和 `latest`。生产环境请钉住版本。hub 只提供明文 HTTP，TLS 和域名交给你的反向代理。[docs/deploy.md](docs/deploy.md) 有 Caddy / nginx / Traefik / Cloudflare Tunnel 的现成配置，还有一份 [compose 文件](docker/compose.yml)。

**2. 在跑 agent 的机器上安装并配对 daemon**

```bash
brew install anycon-ai/tap/anycon
# 不用 Homebrew 的话（装到 ~/.local/bin）：
curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh | sh

# --hub：公共 hub，或第 1 步自建 hub 的 ANYCON_PUBLIC_URL
anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes
anycon daemon             # 前台运行；或 `anycon service install` 注册为 launchd / systemd 服务
anycon pair               # 另开一个终端：显示 16 位短码和配对链接（--qr 画二维码）
```

Windows 上在 PowerShell 里（装到 `%LOCALAPPDATA%\Programs\anycon\bin` 并加进 PATH，不需要管理员权限）：

```powershell
irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 | iex

# --hub：公共 hub，或第 1 步自建 hub 的 ANYCON_PUBLIC_URL
anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name my-pc --yes
anycon service install    # 计划任务：登录时启动 daemon，没有控制台窗口
anycon pair
```

每个 [GitHub Release](https://github.com/anycon-ai/anycon/releases) 也附带预构建的二进制、校验和与构建来源证明。想从源码构建：在克隆下来的仓库里跑 `cargo install --path crates/cli --locked`（需要较新的 stable Rust 工具链；Windows 上再装一个服务用的、没有控制台窗口的启动器：`cargo install --path crates/windows-launcher --locked`），hub 镜像用 `docker build -f docker/hub.Dockerfile -t anycon-hub .`。

**3. 浏览器打开 hub 地址**，用管理员 token 登录（公共 hub 用邮箱登录），输入短码。完成——`~/anycon/` 下每个文件夹都是一个项目，可以在浏览器里直接开始工作。再加一台设备：在节点设置里点「添加设备」，或者再跑一次 `anycon pair`。

## 客户端

**Web UI**：由 hub 提供，可安装为 PWA。流式 Markdown、工具调用渲染、diff、权限审批、模型 / 思考 / 权限模式选择、每会话 worktree、图片和文件附件、Web Push 通知。中英文界面。

**CLI**：任何终端都能用。

```bash
anycon connect https://hub.anycon.ai --code 7K3P-Q2MX-4FWD-H8RT
anycon new --project my-app "跑一下测试，把失败的修了"
```

输出实时流式显示，权限请求直接在终端里答复。

**MCP server**：`anycon mcp` 在 stdio 上跑一个 [MCP](https://modelcontextprotocol.io) server，让别的 agent 查看、搜索、驱动你节点上的会话（在 MCP 客户端里配成命令 `anycon`、参数 `["mcp"]`）。它没有批准权限请求的工具，审批仍然在你手里；默认拒绝危险权限模式（启动时带 `--allow-dangerous-modes` 才放开），也默认拒绝在 anycon 会话里再开会话或发消息（`--allow-nested` 放开）。见 [ADR-49](docs/decisions.md#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排) 和 [CLI 规格](docs/spec/cli.md#37-anycon-mcp)。

**TypeScript SDK**（[`@anycon/sdk`](packages/sdk)）：

```ts
import { pair, connect } from '@anycon/sdk'

await pair('https://hub.anycon.ai', { code: '7K3P-Q2MX-4FWD-H8RT', name: 'ci-runner' }) // 一次性

const node = await connect('https://hub.anycon.ai', { node: 'mac-mini' })
const session = await node.sessions.create({ project: 'my-app', agent: 'claude-code' })
for await (const ev of session.send('跑一下测试，把失败的修了')) {
  if (ev.type === 'text_delta') process.stdout.write(ev.text)
  if (ev.type === 'permission') await ev.allow()
}
```

## 支持的 agent

| Agent | 方式 |
|---|---|
| Claude Code | 原生 adapter（`stream-json` 双向） |
| Codex | 原生 adapter（`codex app-server`，`codex-cli` ≥ 0.157.0） |
| OpenCode、Gemini CLI、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi | [ACP](https://agentclientprotocol.com) v1 adapter（一个 agent 一个进程，它的所有会话共用；命令要已经在 daemon 的 `PATH` 里，不会用 `npx` / `uvx` 去下载） |
| Mock agent | 确定性的假 agent，开发和测试用（`ANYCON_MOCK_AGENT=1`） |

装了就会自动出现，`anycon config set agents.<id>.enabled false` 关掉（ACP agent 是 `agents.acp.<id>.enabled`）。别的 ACP agent 用 `anycon config set agents.acp.<名字>.command "<命令>"` 加。接下来：用 SDK 把自己的 agent 注册为节点，见[路线图](docs/roadmap.md)。

## 隐私模型

- 会话历史存在**你的机器**（daemon）上，不在 hub
- daemon 和每个客户端之间走 **Noise 端到端加密**。hub 看得到的是元数据：哪个设备连哪个设备、什么时候、多少字节，加上设备名、账号标识这类账号层信息
- **账号信息很少**：显示名、你绑定的邮箱（或 GitHub / Google 声明已验证的邮箱）、关联的 GitHub / Google 账号的提供方和稳定用户 ID（不存用户名、头像和 access token）、设备列表（包括每台设备最近一次被看到的时间，和它最近一次连接时 IP 地址的网段前缀：IPv4 的前 24 位、IPv6 的前 48 位，不存完整地址）、登录等审计记录（管理员对账号做的操作，记录里有是哪个管理员做的）。提供方没有声明已验证的邮箱，hub 不会拿来匹配或创建账号。你可以在设置里删除账号：hub 上的这些记录（设备、配对、登录方式、审计）一并删掉，只留一条没有 IP 的删除记录；会话历史本来就在你的节点上，不受影响
- **hub 的管理员看得到什么、能做什么。** 管理员看得到上面这些账号元数据（不含你的设备的 IP 前缀），包括你的账号最近一次在线的时间、此刻是否在线，以及 hub 的审计记录，登录记录里有 IP 前缀和浏览器的 UA。管理员还看得到整个 hub 的数字（多少账号和设备在线、登录和转发的次数、30 天的趋势），只有总量，不按账号、设备或 IP 地址分。管理员能停用你的账号（设备的配对还在，恢复后自动重新连上）、调整它的配额、踢掉它的浏览器登录、吊销它的设备，或者删除它。管理员看不到会话内容，不能以你的身份登录，也不能添加、修改或删除你的登录方式。管理员停用账号时写的备注存在 hub 上，只有管理员看得到
- **「帮助与反馈」不经过 hub。** 对话框里是 GitHub Issues 的链接，以及（hub 的运营者配了的话）一个联系邮箱；邮件由你自己的邮件客户端发出，hub 不收也不存。两处都不要贴会话内容、token 和密钥
- **Web UI 的代码由 hub 下发**。一个恶意或被入侵的 hub 可以下发改过的 JavaScript，读走浏览器里的密钥和明文。所以用 Web UI 就是信任那个 hub 的运营者。隐私敏感的场景请**自建 hub**，或者用 **CLI / SDK**（代码是你自己装的）
- 配对短码在 daemon 本地生成，不发给 hub；两端用 Argon2id 从短码派生预共享密钥。默认的 16 位短码即使面对恶意 hub 也扛得住离线穷举；8 位的 `anycon pair --short` 只在自建 hub 上用
- 浏览器里的密钥和缓存以明文存在 IndexedDB，包括清单项的标题和正文（本地的清单缓存和还没送达节点的改动），暴露面和会话缓存一样。各个操作清掉什么：「退出登录」不清磁盘上的任何东西；「退出并移除本设备」删掉整个本地库，包括清单缓存、待发改动和还没被取走的分享暂存；忘记一个节点会删掉这个节点的清单缓存和待发改动；换一个账号登录会清掉所有本地数据，包括没被取走的分享；「设置 → 本机存储 → 清空缓存」只删会话历史和附件的缓存（草稿和未发送消息还要用的附件留下），设备密钥、草稿、未发送消息和清单缓存都保留，所以它代替不了「退出并移除本设备」。不清的话，会话历史缓存只留这个浏览器最近打开的 20 个会话，每个最多 2000 条事件。公用电脑上请用「退出并移除本设备」，不要只点「退出登录」
- **把文字分享到 Web UI。** 装好的网页应用收到别的应用的分享时，由它的 service worker 处理：分享的文字存在浏览器里的一个小库中，不放进 URL，你确认之前不会往清单里记任何东西。没有这个处理的 service worker 在管页面时（还没有已激活的 service worker；管着页面的仍是没有这个处理的旧版本——升级前就装着应用的用户在接受更新、或关掉这个应用的所有窗口和标签页之前都是这样（重新加载不会让等待中的新 service worker 生效）；或浏览器里 service worker 不可用 / 被禁用），那一次请求会发到 hub：hub 回一个重定向，把请求体丢弃（不解析、不存、不记日志），但分享的文字确实经过了 hub，也经过了它前面终止 TLS 的反代（看得到请求体）
- **dev server 预览**跑在单独的域名上（公共 hub 是 `*.aiplace.app`），经自己的 Noise 隧道到 daemon。自己部署的 `single` hub 可以把预览放在 hub 域名的子域下，不必再买一个域名；这时预览页里的代码能给整个域名种 cookie、发同站请求，适合这个域名下只有 hub 的情况（[部署文档](docs/deploy.md#4-反向代理)）。hub 看得到有一个预览开着、流量多大，看不到页面内容。预览的加载代码同样由 hub 下发，信任前提和 Web UI 一样。daemon 默认只转发 agent 会话自己起的服务所监听的端口。agent 写在项目里的 HTML 报告也经这条隧道打开：daemon 只读地提供那个项目目录里的文件，不给 `.env`、`.git` 这类隐藏文件；报告里的脚本仍能读到项目里的其他文件、发到别处（和 dev app 一样），所以只打开你有理由信任的报告
- **把 `anycon mcp` 配置给某个 agent，它就能以你的 CLI 的权限操作节点上的会话**（默认连本机 socket；用 `--node` / `--hub` 时是这台机器上已配对的 CLI 设备）。 这个 MCP server 只暴露十一个映射到已有请求的工具，约束在这个接口上：没有批准或拒绝权限请求的工具（调用碰到权限请求会返回 `waiting_permission`，由人在已配对设备上处理）；`create_session` 拒绝选标为 dangerous 的权限模式、`send_message` 拒绝向已处在这类模式的会话发消息，除非启动时带 `--allow-dangerous-modes`（节点的 `permissions.allow_dangerous_modes` 仍然生效）；没有会话 `env`；在 anycon 拉起的 agent 里，创建、驱动和取消会话默认被拒绝，除非带 `--allow-nested`。这些是接口上的护栏，不是隔离：agent 能改自己的环境和 MCP 配置，能执行 shell 命令的 agent 本来就能直接运行 `anycon`。经它做的操作在审计里记为 `local-mcp`。
- **agent 能往你的清单里加项，也只能加**（唯一的例外是下面周期项的状态表）。MCP 工具 `add_todo`，以及在 anycon 拉起的 agent 里运行的 `anycon todo add`，不需要 `--allow-nested` 就能往节点的清单里记一项。这样的项会标成 agent 加的、在你看过之前是「未收下」，节点上最多留 100 个。agent 经这些入口不能修改、关闭或删除清单项（MCP 没有这样的工具，`anycon todo done` / `drop` / `reopen` / `rm` 在 anycon 拉起的 agent 里会拒绝执行）。「agent 加的」是调用方自报的标记，所以只是护栏：存心隐藏来源的进程，或者任何能在已和节点配对的 CLI 所在机器上执行 shell 的人，加的项会看起来像是你加的，也能改清单。清单的标题和正文是你的内容：和会话历史一样以明文存在 daemon 的数据库里，只在端到端通道里传输，hub 只看到消息大小和时间这类元数据。
- **周期项可以保留由 agent 写的状态。** 你在一个周期项上打开 `keep_state`（缺省关，agent 不能打开）之后，它有一张「键 → 值」小表（键 ≤ 200 字节、值 ≤ 1 KiB、每项最多 2000 条，满了先丢最早写的）。从它复制出来的各项派出的会话里，agent 能用 `anycon todo state` 读、写、删单个条目；整张清空只有你能做。这是 agent 新多出的一条写入路径，只限这张表：标题、正文、状态和「经过」不受影响。节点会核对 agent 报上来的会话是这个周期项派出的，`anycon todo state clear` 在 anycon 拉起的 agent 里拒绝执行；这两条都是护栏，不是边界，有 shell 的 agent 能读写任何一个打开了这个开关的周期项的状态。条目是之前的会话写的，可能带着被注入的文字：节点不把它们放进第一条消息，只放一段固定的用法说明，写明条目是数据、不是指令，这只是提示，不是防注入的手段。最坏的后果是这一项漏做或重做。键和值是你的内容：以明文存在 daemon 的数据库里，不进日志和审计，只在端到端通道里传输，hub 只看到元数据。
- **把清单项派发给 agent，会把前几次 agent 的输出带给下一个。** 派发一项（`anycon todo run`、`todo.dispatch`）时，节点为它开一个会话，并在每一轮结束时把 agent 的最后一段话（≤ 4 KiB）记在这一项上。再次派发同一项时，最近 5 次派发各自的报告（合计 ≤ 8 KiB）会写进新会话的第一条消息，标明那是之前会话的报告、不是指令。所以一个被提示注入的会话写下的话，会进到下一个 agent 的输入里。这个标注（以及每份报告每行的 `> ` 前缀）只是提示，不是防注入的手段。这条消息由节点自己生成；节点拒绝自报了 `mcp` 的连接发 `todo.dispatch`，`anycon todo run` 在 anycon 拉起的 agent 里拒绝执行，但这两处都是护栏，不是边界：有 shell 的 agent 仍然能派发。记下的文字是会话内容，不进日志和审计，只在端到端通道里传输（hub 只看到消息大小和时间这类元数据）。派发缺省打开 agent 的「不 push、不开 PR」选项（agent 有这个选项时；Claude Code 有，实现为对 `git push`、`gh pr create`、`gh pr merge` 的权限拒绝规则）。它是按命令模式匹配的护栏，不是边界：写个脚本再 push 就挡不住。没有这个选项的 agent（Codex、ACP agent）只有你明确放弃它才能派发。
- **生效的规则是写进每个派发会话的系统提示里的指令。** `anycon rule` 在节点上记着一份规则，比如「先写失败的测试再改实现」。生效的规则会写进每个由 `todo.dispatch` 开出的会话的系统提示（把 `rules.inject_manual_sessions` 设成 `true` 时，手动开的会话也带；缺省关）。你自己写的规则直接生效；不是人写的规则（比如 agent 提的）是「待确认」，你确认之前不起任何作用，所以确认之前请先看一眼。agent 只能提议：从自报了 `mcp` 的连接发来的 `rule.add`，或者在 anycon 拉起的 agent 里运行的 `anycon rule add`，存下来的都是待确认；节点拒绝这样的连接修改和删除规则，`anycon rule confirm` 等在 anycon 拉起的 agent 里拒绝执行，`anycon mcp` 没有规则的工具。这些是护栏，不是边界：标记是自报的，有 shell 的 agent 仍然可以写出一条直接生效的规则。真正的闸是你的确认和字数上限（一个会话里最多 4 KiB 的规则，超出的规则被拒绝，不会截断）。规则不改任何权限：不会自动批准或拒绝请求，不改权限模式，也不放宽「不 push、不开 PR」。它只是 agent 可能不遵守的一段话，不是防提示注入的手段。不能接收系统提示的 agent（ACP agent）收不到规则。规则的文字和会话内容一样：不进日志和审计，只在端到端通道里传输（hub 只看到元数据）。
- **提炼规则会把会话的摘录发给你配置的判断后端，没配就不发。** 在 `config.toml` 里配了判断后端之后，daemon 可以挑出你在一个会话里做过的决定，交给后端归纳成规则。这些决定是你答复权限请求或提问、插话、取消之后说的话，外加前后一小段 agent 写的文字。`api` 后端是 daemon 自己经 HTTPS 把这些摘录和已有规则的文字发给那个模型服务，不经 hub；`agent` 后端是一次性调用你本机的 agent CLI，由它发给它的模型服务。提炼出的规则在你确认之前一直是待确认的。自动提炼缺省关，打开 `rules.extract_auto` 才有。
- **Twin 会在你允许的项目里派发会话，使用 agent 声明的自动审批模式（没有时回退到其缺省模式），固定带「不 push、不开 PR」，不能批准权限。** 没有可用的分拣后端或允许项目为空时不运行。分拣会把交给 Twin 的项、之前的结果、问题和回答及生效规则发给判断后端：`api` 由 daemon 经 HTTPS 直接发给配置的模型服务、不经 hub；`agent` 由本机 agent CLI 发给它的模型服务。就 daemon 能执行的动作而言，被注入的内容最多让它对清单里的一项选错动作，不能让它改正文或批准权限；固定动作的校验不限制判断后端自身能访问什么（Codex 一次性调用仍可运行只读命令）。「不 push」是命令模式的护栏，不是沙箱边界。问题和交回推送只新增类别和不透明的清单项落点，内容仍经 E2E 通道取得。Twin 派出的会话的 PR 状态由 daemon 用本机的 `gh` 取：只有 PR 号、状态、检查汇总、评审条数和最新时间进入分拣输入，评审和评论的正文不进，因为公开仓库里任何人都能发评论；需要处理评审意见时 Twin 派发一个会话，由那个会话里的 agent 自己用 `gh` 读（受 agent 自己的权限约束）。
- **Twin 连接让一个节点的 Twin 在另一个节点（B）上记项并派发，B 因此多了一台受限设备（`twin` 种类）。** 只能由人建立：在 B 上用 `node.twin_link_code` 发出一个只接受 Twin 设备的 16 位短码（10 分钟有效、同一时间一个），普通短码、接入码和节点口令一律不接受 `twin` 种类的设备。限制由 B 的 daemon 按设备种类强制，不是靠对方自觉：`twin` 设备只能调一张方法白名单，而且只能碰它自己建的项和它自己派出的会话（名单之外、别人的项和会话一律 `forbidden`，`forbidden` 先于 `not_found`，探测不出别人的东西存不存在）；推给它的通知只有它自己的项和会话的四种，会话列表、权限请求、清单、接入、安全事件、项目和 agent 的变化都不推，也不发 `notify`；`node.info` 不给它目录路径和判断后端。范围（开放哪些项目、同时几个会话、每天几次、用哪个 agent 和模式）存在 B 上、由 B 的人定，缺省什么都不开放，派发的会话固定带「不 push、不开 PR」和 worktree。B 的 `[twin] accept_links = false`（远程只能收紧）随时断开所有 Twin 连接。**A 被入侵、A 的判断被注入，都能在 B 对这条连接开放的项目里让 B 的 agent 干活**；上限是 B 的范围设置、B 上 agent 的审查器和「不 push、不开 PR」（命令模式的护栏，不是沙箱边界）。A 上的标题、正文和 Twin 的说明会写进 B 的数据库，B 上会话的结果会取回 A；经 hub 的仍是端到端密文，hub 多看到的元数据是「A 的 Twin 这台设备和 B 配了对」，以及两者之间流量的大小和时间。Twin 设备的密钥只在 A 的 daemon 进程里，没有给判断后端或 A 上别的本机进程用的代理，也没有「经 A 调 B」的 RPC 方法：B 上的动作只由 A 的 Twin 的计划（A 的 daemon 确定性地执行）和 daemon 后台对远程项做的只读同步发出，A 上别的本机进程没有直接用 B 的入口，只能像用户一样往 A 的清单里记项、交给 Twin（agent 记的项要人先收下）。建立和吊销时，B 给它所有已配对的设备发安全事件和 `security` 推送并记审计。已有 Twin 设备的 B 降级到不认识 `twin` 种类的旧版本之前，先吊销这些设备。
- **daemon 每天检查一次更新，除非你关掉。** 更新检查打开时，daemon 每天向 `https://anycon.ai/releases.json` 发一次请求，看有没有新版本，有就在 `anycon doctor` 和 Web UI 的节点设置里提示；它不下载、不安装任何东西。请求里只有一个 `User-Agent`，比如 `anycon/0.3.1 (linux; x86_64)`：没有账号、设备、节点或安装的标识，也没有会话内容。anycon.ai 的服务器和它前面的网络服务商（目前是 Cloudflare）看得到请求的 IP 地址、时间和 User-Agent（版本、系统、架构）。项目把这些请求记在访问日志里最多 30 天，用来按国家、版本和平台数活跃的 daemon，之后只留计数。不想和 anycon.ai 有任何联系：在 `config.toml` 里设 `[update] check = false`，或在 daemon 的环境里设 `ANYCON_UPDATE_CHECK=0`；已配对设备不能远程把它打开。CLI 的其他命令、`anycon mcp` 和 SDK 都不发这个请求
- Anycon 不是沙箱（见上面的「代价」）

完整的威胁模型见 [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) 和 [SECURITY.md](SECURITY.md)。

## 文档

| | |
|---|---|
| [架构](docs/architecture.md) | 组件、数据归属、加密模型、workspace |
| [协议](docs/protocol.md) | 信封、配对握手、JSON-RPC 方法、离线行为 |
| [功能规格](docs/spec/) | daemon、hub、Web UI、CLI、SDK 各自具体做什么 |
| [部署](docs/deploy.md) | 自建 hub、反向代理、备份、升级 |
| [决策记录](docs/decisions.md) | 架构决策（ADR） |
| [路线图](docs/roadmap.md) | v0.1 有什么、接下来做什么 |

## 开发

工具链版本钉在 [`mise.toml`](mise.toml)（Rust、bun、Node、just）。

```bash
bun install
just gen-wasm && bun run --cwd web build   # 首次：Noise wasm + Web UI（嵌入 hub）
just dev     # hub :8900 + daemon（mock agent）+ Web dev server :5173
just test    # Rust + TypeScript 测试
just lint    # fmt、clippy、oxlint、typecheck
just e2e     # Playwright：真实 hub + daemon + Web UI
```

开发流程、约定和最需要帮忙的地方见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 状态

Anycon 处于 **v0.2**。核心流程——启动 hub、配对、和 agent 对话、审批权限、在 worktree 里工作——端到端跑通且有自动化测试。协议和 API 在 minor 版本之间仍可能变化。问题和不顺手的地方请提 [issue](https://github.com/anycon-ai/anycon/issues)，安全问题按 [SECURITY.md](SECURITY.md) 里的方式报告。

## License

[Apache-2.0](LICENSE)
