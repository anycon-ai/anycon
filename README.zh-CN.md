<p align="center">
  <img src="web/public/logo.svg" width="80" alt="Anycon logo">
</p>

<h1 align="center">Anycon</h1>

<p align="center">
  <strong>人离开电脑，agent 不停工。</strong>
</p>

<p align="center">
  它在你自己的机器上跑。你用手机浏览器看进展、点批准、派新活。<br>
  手机上什么都不用装。
</p>

<p align="center">
  <a href="#快速开始"><strong>快速开始</strong></a> ·
  <a href="#功能">功能</a> ·
  <a href="https://hub.anycon.ai">Web UI</a> ·
  <a href="#文档">文档</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/anycon-ai/anycon/releases"><img src="https://img.shields.io/github/v/release/anycon-ai/anycon?label=release&color=2563eb" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-2563eb" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux%20%7C%20Windows-555" alt="支持 macOS、Linux 和 Windows">
</p>

<p align="center">
  <img src="docs/assets/readme/zh/hero.webp" width="100%" alt="动图：手机在前，后面是桌面上的 Anycon Web UI。「待处理」本来是空的，agent 的权限请求到了，点开会话，点了三次「允许」，agent 把失败的测试修好">
</p>

agent 做到一半停下来，问你能不能运行一条命令，而你在地铁上。掏出手机打开一个网页，看一眼它做了什么，点「允许」，它接着干。趁还没忘，再把下一个想法发过去。

这个网页就是 Anycon。跑 agent 的那台机器（家里的 Mac mini、工作站、服务器）主动出站连一个叫 **hub** 的小中继，你的浏览器在那里和它接上：不需要公网 IP，不需要 VPN，不需要端口转发。

它能驱动 Claude Code、Codex，以及[经 ACP 接入的另外八个 agent](#支持的-agent)。agent 在那台机器上装好并登录了，Anycon 就能用它。

## 为什么用 Anycon

- **活不等人。** 会话跑在你的机器上，浏览器开不开都在跑。在手机上看进展、批准或拒绝请求、回复，或者开一个新任务。
- **手机上什么都不用装。** Web UI 就是完整的客户端：任何现代浏览器里的一个网页。不用应用商店，不用 VPN app，不用 SSH 客户端。要不要添加到主屏幕随你。
- **你的机器，你的订阅。** agent 在你真实的代码目录里工作，本地数据库、GPU、凭据、装好的工具都在。Anycon 运行的是你已经登录的 agent CLI，不转卖 token。

底下还有：

- **端到端加密。** 会话历史留在你的机器上。客户端和 daemon 之间是 Noise 会话，hub 只转发密文、只看到元数据。有一个大的例外，和 Web UI 的代码有关，见[隐私模型](#隐私模型)。
- **所有 agent 在一处。** 每个 agent 有自己的模型、思考等级和权限模式，客户端从 daemon 那里得知，不内置。
- **一个容器就能自建。** hub 是一个 Docker 镜像加一个 SQLite 文件。也可以先用公共 hub，之后再搬。代码以 Apache-2.0 发布。

## 快速开始

在跑 agent 的机器上敲几条命令，然后在任何设备上打开一个网页。需要两样东西：那台机器上的 `anycon`，和一个 hub。下面的步骤用 [hub.anycon.ai](https://hub.anycon.ai) 上的公共 hub；用自己的见[自建 hub](#自建-hub)。

**1. 在跑 agent 的机器上安装 `anycon`**（daemon 和 CLI 是同一个二进制）

| 平台 | 命令 |
|---|---|
| macOS、Linux | `curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh \| sh` |
| Windows（PowerShell） | `irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 \| iex` |

安装脚本装到 `~/.local/bin`，这个目录不在 `PATH` 里的话，脚本会打印要加的那一行。这样装的可以自更新：运行 `anycon update`，在 Web UI 的节点设置里点「立即更新」，或者用 `anycon config set update.auto true` 打开自动安装。也可以用 Homebrew（`brew install anycon-ai/tap/anycon`），但之后要用 `brew upgrade anycon` 升级。Windows 安装和从源码构建的也不能自更新。

**2. 接到 hub 上并启动**

```bash
anycon init
```

它逐项解释并问三个问题，直接回车就用建议的答案：hub（公共 hub）、workspace 目录（`~/anycon`）和这台机器的名字（主机名）。写好配置之后，它会问要不要立即启动 daemon 并在以后登录时自启，等 daemon 连上 hub，然后显示 16 位配对短码。

写脚本时把每一项都给全、跳过提问：`anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes`，再 `anycon service install`（立即启动 daemon，以后登录时自启；想在前台跑就用 `anycon daemon`）和 `anycon pair`（显示短码和配对链接；`--qr` 画二维码）。

**3. 浏览器打开 [hub.anycon.ai](https://hub.anycon.ai)**，用邮箱登录，输入短码。完成：`~/anycon/` 下每个文件夹都是一个项目，可以直接开始工作。别的什么都不用装：手机上用浏览器打开同一个地址，用同样的办法配对（或者在已经配对的浏览器上批准它）；要不要添加到主屏幕随你。

**还需要一个 agent**：在那台机器上装好并登录，比如 [Claude Code](https://claude.com/product/claude-code) 或 [Codex CLI](https://developers.openai.com/codex/cli)。`anycon agents` 会列出 daemon 找到了哪些 agent。

公共 hub 跑的是和自建 hub 相同的 release，免费套餐每个账号一个节点（一台运行 daemon 的机器）。Web UI 的代码由 hub 下发，用它的 Web UI 就是信任它的运营者（[隐私模型](#隐私模型)）。隐私敏感的使用请自建 hub，或者用 CLI / SDK。它的[服务条款](https://anycon.ai/zh/terms)和[隐私政策](https://anycon.ai/zh/privacy)在 anycon.ai 上。

### 自建 hub

```bash
docker run -d --name anycon-hub -p 8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:latest
docker logs anycon-hub    # 首次启动会打印一次管理员 token
```

然后第 2 步 `anycon init` 问 hub 时填你的 `ANYCON_PUBLIC_URL`（或者用 `--hub` 传），第 3 步用管理员 token 登录。hub 只提供明文 HTTP，TLS 交给它前面的反向代理。[docs/deploy.md](docs/deploy.md) 有 Caddy / nginx / Traefik / Cloudflare Tunnel 的现成配置、一份 [compose 文件](docker/compose.yml)，以及备份和升级。想让别人自助注册（邮箱验证码或 GitHub / Google 登录，带配额），用 `ANYCON_MODE=multi`（[docs/deploy.md § 9](docs/deploy.md#9-公共-hub-与-multi-模式)）。

<details>
<summary>支持的平台、镜像标签、从源码构建</summary>

- `anycon` 支持 macOS（Apple 芯片和 Intel）、Linux（x86_64 和 arm64，glibc 2.35 及以上）和 Windows（x64，Windows 10 1809 及以上）。安装脚本装到 `~/.local/bin`；Windows 上装到 `%LOCALAPPDATA%\Programs\anycon\bin` 并加进 PATH，不需要管理员权限。
- `anycon service install` 在 macOS 上注册 launchd 服务，在 Linux 上注册 systemd 用户服务，在 Windows 上注册一个登录时启动 daemon、没有控制台窗口的计划任务。
- 自更新（macOS 和 Linux，用安装脚本装的）从 GitHub 下载发布包，离线校验构建来源证明，等没有会话在跑时才重启；新版启动失败就还原二进制和数据库迁移。以 root 运行时不可用。已有的、没有安装标记的独立二进制，在本机运行 `anycon update` 并确认后纳入自更新。见 [docs/spec/daemon.md § 24](docs/spec/daemon.md#24-更新检查)。
- 每个 [GitHub Release](https://github.com/anycon-ai/anycon/releases) 也附带预构建的二进制、校验和与构建来源证明。
- hub 镜像有 `linux/amd64` 和 `linux/arm64` 两种架构，标签是 `<版本>`（如 `0.4.5`）、`<主>.<次>`（`0.4`）和 `latest`。生产环境请钉住版本。
- 从源码构建：在克隆下来的仓库里跑 `cargo install --path crates/cli --locked`（需要较新的 stable Rust 工具链；Windows 上再装一个服务用的、没有控制台窗口的启动器：`cargo install --path crates/windows-launcher --locked`），hub 镜像用 `docker build -f docker/hub.Dockerfile -t anycon-hub .`。

</details>

## 功能

<table>
<tr>
<td width="42%" valign="middle">

### 在手机上，不用装 app

在手机浏览器里打开同一个地址，就是小屏幕上的完整 Web UI：看会话、批准命令、记一项、开新任务。

想要桌面图标，或者想在 agent 需要你、做完的时候收到推送，就把它添加到主屏幕。iOS 上只有加到主屏幕的网页应用才收得到推送。

</td>
<td width="58%" align="center">
  <img src="docs/assets/readme/zh/phone.webp" width="100%" alt="三个手机画面：一个做完的会话、一个等你批准命令的会话、清单">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### 会话与审批

Markdown 随 agent 的输出流式显示，工具调用、diff、思考过程各有各的呈现。每个会话可以选模型、思考等级和权限模式。

权限请求会以卡片出现在每一台已配对的设备上，手边是哪台就在哪台上答复。

</td>
<td width="58%">
  <img src="docs/assets/readme/zh/session.webp" width="100%" alt="Web UI 里的一个 Claude Code 会话：左边是项目树，对话里有内嵌的 diff、工具调用和已批准的请求">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### 每个会话一个 worktree

每个会话可以在自己的 git worktree 里、自己的分支上工作，几个 agent 可以同时用一个仓库。「改动」标签里看相对 base 分支的 diff、同步 base、跟踪 PR 的状态。

</td>
<td width="58%">
  <img src="docs/assets/readme/zh/changes.webp" width="100%" alt="会话的「改动」标签：agent 在它的分支上改了哪些文件，以及其中一个文件的 diff">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### dev server 预览

agent 起了 dev server 之后，在会话里直接打开它，电脑和手机上都行。页面经它自己的端到端加密隧道到你的机器，hub 不做明文反代。

</td>
<td width="58%">
  <img src="docs/assets/readme/zh/preview.webp" width="100%" alt="打开了预览面板的会话，里面是 agent 起的 dev server 提供的商店页面">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### 待处理和清单

「待处理」把所有节点上等你的事列在一页：权限请求、计划、提问、做完等你验收的改动。不用打开任何一个会话就能清完。

两下就能记一项，交给 agent 去做，做完回来验收。

</td>
<td width="58%">
  <img src="docs/assets/readme/zh/inbox.webp" width="100%" alt="「待处理」页：一条等批准的命令在列表旁边展开，下面是一项做完等验收的清单项">
</td>
</tr>
<tr>
<td width="42%" valign="middle">

### 终端、脚本和别的 agent

`anycon new` 把会话流式输出到终端，权限请求就地答复。[TypeScript SDK](packages/sdk) 在脚本里做同样的事。`anycon mcp` 让别的 agent 查看、搜索、驱动你的会话；它没有批准权限请求的工具，审批仍然在你手里。

</td>
<td width="58%">
  <img src="docs/assets/readme/zh/cli.webp" width="100%" alt="终端里对一个项目运行 anycon new：agent 的工具调用和它的回答">
</td>
</tr>
</table>

**还包括：**

- **Twin**。把清单项交给 Twin，它判断每一项该怎么办，并在你允许的项目里派发会话。它不能批准权限请求，它派出的会话固定带 agent 的「不 push、不开 PR」选项。
- **规则**。把你要的做法写下来（「先写失败的测试再改实现」），规则会写进派发会话的系统提示。agent 提的规则在你确认之前不起作用。
- **搜索**。对节点上的会话做全文搜索。
- **文件**。只读地浏览项目，渲染 Markdown，打开 agent 写的 HTML 报告。
- **附件**。贴图片给模型看；其它文件复制进会话的工作目录。
- **文件夹即项目**。在任何客户端都能新建、克隆，或者关联机器上已有的目录。
- **多台机器**。可以配对任意多个节点，按空间分组，比如家里和公司。
- **不用短码接入新设备**。登录账号之后，用节点口令解锁，或者在已配对的设备上批准。在机器上运行一次 `anycon passwd` 设口令；它也用来确认已配对设备对节点设置的放宽类改动。
- **Web Push 和邮件**通知，可安装的 PWA，快捷键和命令面板，中英文界面。
- **多人用的 hub**。`multi` 模式有自助注册和按账号的配额；管理员有一个管理账号、设备和审计记录的控制台。

```bash
anycon connect https://hub.anycon.ai --code 7K3P-Q2MX-4FWD-H8RT
anycon new --project my-app "跑一下测试，把失败的修了"
```

```ts
import { connect } from '@anycon/sdk'

const node = await connect('https://hub.anycon.ai', { node: 'mac-mini' })
const session = await node.sessions.create({ project: 'my-app', agent: 'claude-code' })
for await (const ev of session.send('跑一下测试，把失败的修了')) {
  if (ev.type === 'text_delta') process.stdout.write(ev.text)
  if (ev.type === 'permission') await ev.allow()
}
```

## 为什么不直接……

**……用手机 SSH 进 tmux？** 可以，而且如果你要的就是终端，就该用它：Anycon 不做远程 shell。但那样要 VPN 或者开端口，要在手机键盘上敲终端，agent 在等你的时候也没人告诉你，除非自己搭一套。Anycon 给你的是审批按钮、渲染好的 diff，以及打开之后才有的推送通知，机器不用开任何入站端口。

**……用 agent 厂商的云端或 app？** 云端 agent 跑在厂商的沙箱里：代码克隆进容器，依赖重装，内网服务够不到。厂商自己的远程功能只管它自家的 agent。Anycon 把你机器上的所有 agent 放在同一个网页后面，中继还可以自己跑。

**……用带手机伴侣 app 的桌面应用？** 那样每台设备都要装，手机还要过应用商店。Anycon 的客户端是一个网址。

## 支持的 agent

| Agent | 方式 |
|---|---|
| Claude Code | 原生 adapter（`stream-json` 双向） |
| Codex | 原生 adapter（`codex app-server`，`codex-cli` ≥ 0.157.0） |
| Antigravity CLI | 原生 adapter（`agy acp`，`[agents.antigravity]`） |
| Gemini CLI | ACP v1 adapter；个人用户已于 2026-06-18 迁到 Antigravity CLI |
| OpenCode、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi | [ACP](https://agentclientprotocol.com) v1 adapter。命令要已经在 daemon 的 `PATH` 里，不会用 `npx` / `uvx` 去下载 |
| 别的 ACP agent | `anycon config set agents.acp.<名字>.command "<命令>"` |

装了就会自动出现，`anycon config set agents.<id>.enabled false` 关掉（通用 ACP agent 是 `agents.acp.<id>.enabled`）。接下来：用 SDK 把自己的 agent 注册为节点，见[路线图](docs/roadmap.md)。

## 代价

- **没有隔离**。agent 以你的用户身份跑在你的机器上，workspace 边界靠 agent 自己的权限审批，不是 OS 级沙箱
- **机器要常开**，联网、备份都是你的事
- **模型 API 照样看得到上下文**。你机器上的 Claude Code 依然把提示发给它的模型提供方，Anycon 不改变这一点

**不做**：终端和远程 shell、编辑器、issue 跟踪、团队协作。

## 隐私模型

<p align="center">
  <img src="docs/assets/readme/zh/privacy.webp" width="100%" alt="示意图：你的设备（CLI、SDK、Web UI）和你的机器（daemon）之间是一条 Noise 端到端加密的通道，从 hub 中间穿过。hub 转发密文，看得到元数据：哪个设备连哪个设备、什么时候、多少字节，以及设备名、账号标识这类账号信息。会话历史存在你的机器上，agent 也在那里以你的用户身份运行。一条箭头从 hub 指向 Web UI：Web UI 的代码由 hub 下发，用它就是信任这个 hub 的运营者；CLI 和 SDK 的代码是你自己装的">
</p>

- 会话历史存在**你的机器**（daemon）上，不在 hub。daemon 和每个客户端之间走 **Noise 端到端加密**，hub 看得到的是元数据：哪个设备连哪个设备、什么时候、多少字节，加上设备名、账号标识这类账号层信息。压缩消息的字节数也反映内容的可压缩程度
- **Web UI 的代码由 hub 下发**。一个恶意或被入侵的 hub 可以下发改过的 JavaScript，读走浏览器里的密钥和明文。所以用 Web UI 就是信任那个 hub 的运营者。隐私敏感的场景请**自建 hub**，或者用 **CLI / SDK**（代码是你自己装的）。本地直连（缺省关）只改变同一台机器上的浏览器和节点之间流量走哪里，Web UI 的代码仍由 hub 下发
- **判断后端只有你配了才用**。配了之后，Twin 和规则提炼会把清单项、规则和会话摘录发给它：`api` 后端由 daemon 经 HTTPS 直接发给你配置的模型服务，不经 hub；`agent` 后端由本机的 agent CLI 发给它自己的模型服务
- **镜像只有你建立了连接才用**。建立之后，项目所在节点上的会话可以用另一个节点上的 agent：会话里读到的文件、命令输出和你的消息会进到那个节点上的 agent 进程，并经那边的登录发给模型提供方；那边的 agent 能不经审批读会话工作目录里的文件（`.git` 里面的除外）和当前提交的 git 历史，写文件和跑命令按会话的权限模式审批。其中「自动」模式由那边 agent 自己的审查器放行命令，不再逐条问你；它只在你对那条连接打开了「信任对方的审查器」之后才有（缺省关），这台节点核实不了审查器做了什么。流程的角色也可以用这样的 agent，一次运行会自己接连开很多个这样的会话。两个节点之间仍是端到端加密，hub 只看到元数据
- **人开始流程之后，daemon 可以无人值守地在运行专用的 worktree 里启动 agent，并在运行分支上提交检查点。** 声明的上游输出可以进入下游提示。daemon 不执行 push；要让角色的 agent 在没有「不 push、不开 PR」护栏的情况下运行，开始请求必须明确给该角色 `no_push: false`。流程内容经 Noise 传输，hub 只看到元数据。`flow_waiting` 通知只额外带类别和不透明的 `todo_<id>`。见[流程规格](docs/spec/daemon.md#30-流程)。
- **流程可以执行在机器上定义的检查命令，也可以调用节点的判断后端。** `check` 步骤执行的命令只能由机器主人在节点所在的机器上定义；它以 daemon 用户的权限执行，不经过 agent 的权限审批和沙箱，跑的可能是 agent 刚写的测试。另一台节点的主人在那台机器上打开远程检查之后（缺省关），`check` 步骤也可以放到那里执行：那台节点在运行的代码上执行它自己定义的命令，代码经端到端加密的通道传过去。`judge` 步骤和流程的起草会把清单项的文字、引用的步骤输出或你写的描述交给节点配置的判断后端；后端是 `api` 种类时由 daemon 直接发给那个模型服务，不经 hub。见[隐私模型](docs/privacy.zh-CN.md)。

这里只是要点。全文在 [docs/privacy.zh-CN.md](docs/privacy.zh-CN.md)：账号里存了什么、hub 的管理员看得到什么和能做什么、浏览器里存了什么、配对短码、dev server 预览、已配对设备能改哪些节点设置、daemon 检查和安装更新时联系谁，以及 MCP、清单、流程、规则、Twin、Twin 连接、镜像和远程检查各自的确切限制。威胁模型见 [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) 和 [SECURITY.md](SECURITY.md)。

## 文档

| | |
|---|---|
| [架构](docs/architecture.md) | 组件、数据归属、加密模型、workspace |
| [协议](docs/protocol.md) | 信封、配对握手、JSON-RPC 方法、离线行为 |
| [功能规格](docs/spec/) | daemon、hub、Web UI、CLI、SDK 各自具体做什么 |
| [部署](docs/deploy.md) | 自建 hub、反向代理、备份、升级 |
| [隐私模型](docs/privacy.zh-CN.md) | hub、hub 的运营者、你的设备和 agent 各自看得到什么、能做什么 |
| [决策记录](docs/decisions.md) | 架构决策（ADR） |
| [路线图](docs/roadmap.md) | 已经发布了什么、接下来做什么 |
| [更新日志](CHANGELOG.md) | 每个版本改了什么 |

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

开发流程、约定和最需要帮忙的地方见 [CONTRIBUTING.md](CONTRIBUTING.md)。协议和 API 在 minor 版本之间仍可能变化。问题和不顺手的地方请提 [issue](https://github.com/anycon-ai/anycon/issues)，安全问题按 [SECURITY.md](SECURITY.md) 里的方式报告。

## License

[Apache-2.0](LICENSE)
