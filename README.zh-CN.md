<h1 align="center">
  <a href="https://anycon.ai/zh/"><img src="docs/assets/readme/zh/banner.webp" width="100%" alt="在手机浏览器中打开 Anycon，远程控制运行在 Mac mini 和 Windows 笔记本上的多个 Agent。"></a>
</h1>

**用 Anycon，你可以在一个浏览器里远程控制多台机器上的多个编程 Agent。** 让 Claude Code、Codex 和[其他 Agent](#支持的-agent) 在各自的机器上并行工作。在浏览器里派任务，用电脑或手机打开同一个「待处理」页，就能批准命令、回答问题、验收改动。

开源 · 可自建 · [会话通信端到端加密](#隐私模型)

<p align="center">
  <a href="#快速开始"><strong>快速开始</strong></a> ·
  <a href="https://anycon.ai/zh/#demo">观看演示</a> ·
  <a href="https://anycon.ai/zh/docs/">使用指南</a> ·
  <a href="https://x.com/Anyconai">关注 X</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/anycon-ai/anycon/releases"><img src="https://img.shields.io/github/v/release/anycon-ai/anycon?label=release&color=2563eb" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-2563eb" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux%20%7C%20Windows-555" alt="支持 macOS、Linux 和 Windows">
</p>

## 两台机器，一个「待处理」页

发票总额差了一分钱。让 Mac mini 上的 Claude Code 查查哪里算错了。同时，把「给订单页加上 CSV 导出功能」这项任务交给 Windows 电脑上的 Codex。

在手机上打开[「待处理」](https://anycon.ai/zh/docs/inbox-todos/)，核对 Claude Code 发来的测试命令，点 **Allow** 批准这一次。趁 Mac 跑测试，打开 Codex 的改动，看看客户姓名里有逗号时，导出的 CSV 会不会错列。

<p align="center">
  <a href="https://anycon.ai/zh/#demo"><img src="docs/assets/readme/zh/multi-machine.webp" width="100%" alt="官网演示中，mac-mini 上的 Claude Code 在等待批准测试命令，windows-pc 上的 Codex 已完成 CSV 导出功能，等待验收。"></a><br>
  <sub><a href="https://anycon.ai/zh/#demo">观看多机演示</a> · <a href="docs/assets/readme/zh/hero.webp">查看手机审批动图</a></sub>
</p>

## 为什么用 Anycon

- **多台机器的项目放在一起看。** 把每台机器和同一个浏览器配对，在侧栏就能切换项目和会话。还可以用[空间](https://anycon.ai/zh/docs/spaces/)把家里和公司的机器分开。
- **沿用已有的开发环境。** Agent 继续用各台机器上已有的订阅、数据库和工具。关掉浏览器，会话继续跑。
- **手机和电脑都能用。** 每台机器主动连接中继服务 hub，无需安装手机应用、配置 VPN、公网 IP 或端口转发。

运行 Agent 的机器需要保持唤醒和联网。遇到系统弹窗、重启后登录或需要操作桌面应用时，要有[备用办法](https://anycon.ai/zh/docs/#出门前检查)。

## 快速开始

先在电脑上安装并登录一个支持的 agent。下面使用[公共 hub](https://hub.anycon.ai)，也可以[自建 hub](#自建-hub)。

**1. 在运行 agent 的电脑上安装 Anycon。**

macOS 或 Linux

```sh
curl -fsSL https://github.com/anycon-ai/anycon/releases/latest/download/install.sh | sh
```

Windows PowerShell

```powershell
irm https://github.com/anycon-ai/anycon/releases/latest/download/install.ps1 | iex
```

macOS 和 Linux 的安装目录是 `~/.local/bin`。如果命令行找不到 `anycon`，先运行 `export PATH="$HOME/.local/bin:$PATH"`。Windows 安装后请新开一个 PowerShell 窗口。

**2. 启动后台服务，获取配对码。**

```bash
anycon init
```

按回车接受默认的公共 hub、工作区（`~/anycon`）和机器名，也可以自行指定。选择立即启动 daemon 并在登录时自启，再选择配对浏览器。用 `anycon pair` 获取新码，用 `anycon agents` 查看检测到的 agent。

**3. 用电脑或手机打开 [hub.anycon.ai](https://hub.anycon.ai)**，用邮箱登录，输入 16 位配对码。选择工作区里的项目，也可以克隆仓库或关联已有目录。

**4. 核对权限模式，再发第一条消息。** 新会话和手动派发的清单项会预选上次使用的模式或默认模式。节点允许时，Codex 的 **Full Access** 也可能被预选。此时界面只显示警告，手动切换到危险模式时才会要求确认。想在改文件和执行命令前先审批，试试 Claude Code 的 **Always Ask**。

选好项目后，可以问 **「项目的核心功能有哪些测试？告诉我怎么运行。」**

**连接第二台机器。** 在另一台机器上重复前两步，连接同一个 hub。在原来的浏览器里打开侧栏顶部的节点菜单，选「配对另一个节点」，输入新机器的配对码。在菜单中勾选两台机器，就能一起查看它们的项目和请求。[多台机器的设置方法](https://anycon.ai/zh/docs/spaces/)

工作区在移动硬盘上？拔掉硬盘时，其他磁盘上的项目仍可用。主工作区不可用时也能开[临时会话](https://anycon.ai/zh/docs/projects/#临时会话)，默认保存在 `~/.anycon-scratch/`，这类会话不能直接转成项目。重新接上硬盘后，项目会自动出现。

[跟着教程用手机修一个 bug](https://anycon.ai/zh/blog/anycon-from-zero/) · [排查安装问题](https://anycon.ai/zh/docs/troubleshooting/)

公共 hub 免费套餐每个账号最多两个节点（运行 daemon 的机器），含节点在内最多 10 台设备。Web UI 由 hub 提供，使用它意味着信任运营者。详见[隐私模型](#隐私模型)、[服务条款](https://anycon.ai/zh/terms/)和[隐私政策](https://anycon.ai/zh/privacy/)。

<details>
<summary>更新与脚本化安装</summary>

macOS 和 Linux 上用脚本安装的版本支持 `anycon update`，也可以在节点设置里点「立即更新」，或用 `anycon config set update.auto true` 打开自动安装。用 Homebrew 安装（`brew install anycon-ai/tap/anycon`）后通过 `brew upgrade anycon` 升级。Windows 安装和源码构建不支持自更新。

要跳过向导，在跑 agent 的机器上执行以下命令。想在前台运行时，可以用 `anycon daemon` 代替安装服务。需要二维码时用 `anycon pair --qr`。

```bash
anycon init --hub https://hub.anycon.ai --workspace ~/anycon --name mac-mini --yes
anycon service install
anycon pair
```

</details>

## 在浏览器里验收改动

**先试页面，再看代码。** 让 Agent 在所在机器上启动开发服务器。在同一会话的[预览](https://anycon.ai/zh/docs/preview/)里选中对应的端口，试用页面，再切到[改动](https://anycon.ai/zh/docs/worktrees/#查看改动)对照基准分支检查 diff。每个会话都可以有独立的 Git worktree，几个 Agent 能同时在一个仓库里工作。

会话里连续的工具步骤会收成一行，点开就能查看命令和审批结果。点开截图，再轻点要检查的位置，就能按原始大小看细节。

配对手机并打开推送通知，agent 需要你时就能收到提醒。iOS 上要先把 Web UI 添加到主屏幕。

<p align="center">
  <img src="docs/assets/readme/zh/preview.webp" width="86%" alt="直接在会话里预览开发机器上运行的商店页面。">
</p>

## 把重复的活交给 Twin

**每周一检查依赖更新、跑测试，把这件事交给 Twin。** 设好周期清单项后，Twin 可以让 Claude Code 在独立的 Git worktree 里动手，也可以先问你要升到哪个版本，或暂缓处理。运行记录里能看到它的决定和理由。

你指定允许的项目、并发会话数和每天的派发上限。**Twin 不能代你审批权限。** 自动派发要求 agent 支持「不 push、不开 PR」，目前可用的是本机的 Claude Code。

<p align="center">
  <img src="docs/assets/readme/zh/mobile.webp" width="100%" alt="Twin 派发限流任务、询问 SDK 版本。你在「待处理」里回答，在「改动」里检查代码。">
</p>

<details>
<summary>配置 Twin 和第一条规则</summary>

1. 从侧栏顶部的节点菜单打开「管理节点」，进入目标节点的设置，选择「Twin」，为「分拣」选择判断后端。可以用本机的 Claude Code，也可以配置模型 API。从浏览器修改后端需要节点口令，在机器上运行 `anycon passwd` 即可设置。
2. 选择至少有一次提交的 Git 项目，用 Claude Code 执行任务，设定并发会话数和每天的派发上限。第一次点「保存范围」会先试跑。试跑消耗一次判断调用，不执行任务。看过计划再启用 Twin。
3. 在清单项上点「交给 Twin」。如果要定期执行，设置重复周期，并把每次生成的清单项交给 Twin。你可以在「待处理」里回答问题、验收结果。

用[规则](https://anycon.ai/zh/docs/rules/)告诉 agent「修 bug 前先写一个能复现问题的测试」。agent 提议的规则经你确认才生效，规则本身不授予权限。[Twin 使用指南](https://anycon.ai/zh/docs/twin/)

</details>

## 多个 agent 按流程协作

**Claude Code 写代码，Codex 审查，你来拍板。**

比如给订单加上 CSV 导出。你先批准计划。Codex 审查时发现，客户姓名里的引号会导致导出出错，于是把问题交回 Claude Code。下一轮补上修复和回归测试，最后由你验收全部改动。

<p align="center">
  <img src="docs/assets/readme/zh/flow.webp" width="100%" alt="CSV 导出示例流程。你批准计划，Claude Code 实现，Codex 要求返工，修好后回到你这里验收。">
</p>

每次流程都由你手动启动。打开清单项，点「让 agent 处理」，选择「规划、实现、审查」。设置派发上限并核对每个角色的推送权限。选用本机 Codex 时，需要明确接受它可以推送和创建 PR。daemon 会在流程分支上提交检查点，项目需要至少一次 Git 提交，并配好提交者姓名和邮箱。

想把测试也加入流程？在「Twin → 流程」里找到内置模板，点「基于它新建」，再点两个步骤之间的 **+** 插入检查。检查命令要先在节点本机定义。你也可以[自定义流程](https://anycon.ai/zh/docs/flows/)，让独立步骤并行执行，或根据测试结果走不同分支。

## 跨机器协作

**在 Mac 上写代码，在 Linux 上跑测试。** 给流程加一个远程检查步骤。Mac 把这一步的提交发给已连接的 Linux 节点，Linux 在临时 worktree 里运行自己定义的测试命令，把结果和输出末尾传回来。

<p align="center">
  <img src="docs/assets/readme/zh/machines.webp" width="100%" alt="远程检查示意图。Mac 发送检查点代码，Linux 运行测试并向 Mac 返回结果。">
</p>

[远程检查](https://anycon.ai/zh/blog/two-machines-one-crew/)需要在测试机器上明确开启。**检查命令不经过 agent 的权限审批和沙箱。** 两台节点要在同一个 hub 的同一账号下。公共 hub 的免费套餐含两个节点。

如果仓库在 Linux 上，Claude Code 登录在 Mac 上，可以用[镜像](https://anycon.ai/zh/docs/mirror/)让 Mac 上的 agent 在 Linux 上读写文件、运行命令。读取的内容和命令输出会传给 Mac 上的 agent。详见[隐私模型](#隐私模型)。

## 支持的 agent

| Agent | 方式 |
|---|---|
| Claude Code | 原生 adapter（`stream-json` 双向） |
| Codex | 原生 adapter（`codex app-server`，`codex-cli` ≥ 0.157.0） |
| Antigravity CLI | 原生 adapter（`agy acp`，`[agents.antigravity]`） |
| Gemini CLI | ACP v1 adapter |
| OpenCode、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi | [ACP](https://agentclientprotocol.com) v1 adapter。命令要已经在 daemon 的 `PATH` 里，不会用 `npx` / `uvx` 去下载 |
| 别的 ACP agent | `anycon config set agents.acp.<名字>.command "<命令>"` |

装了就会自动出现，`anycon config set agents.<id>.enabled false` 关掉（通用 ACP agent 是 `agents.acp.<id>.enabled`）。各项功能的开发进度见[路线图](docs/roadmap.md)。

## 代价

- **agent 以你的用户身份运行**，Anycon 依赖 agent 自己的权限审批，不提供操作系统级沙箱。
- **机器要保持在线**，备份由你负责。
- **模型提供方仍会收到上下文**，例如你发给 Claude Code 的提示。

编辑代码、远程 shell、跟踪 issue 和团队协作仍需使用其他工具。

## 隐私模型

浏览器和 daemon 都主动连接 hub。会话通信使用 Noise 端到端加密，**会话历史留在你的机器上**。hub 转发密文，能看到设备标识、通信时间和消息大小等元数据。

**Web UI 的代码也由 hub 下发。** 如果 hub 被入侵，攻击者可能下发能读取密钥和会话内容的 JavaScript。敏感项目建议[自建 hub](#自建-hub)，或使用自己安装的 CLI 或 SDK。agent 和你配置的判断后端仍可能向模型提供方发送上下文。

<details>
<summary>查看数据流向图以及 Twin、镜像和流程的权限边界</summary>

<p align="center">
  <img src="docs/assets/readme/zh/privacy.webp" width="100%" alt="示意图：你的设备（CLI、SDK、Web UI）和你的机器（daemon）之间是一条 Noise 端到端加密的通道，从 hub 中间穿过。hub 转发密文，看得到元数据：哪个设备连哪个设备、什么时候、多少字节，以及设备名、账号标识这类账号信息。会话历史存在你的机器上，agent 也在那里以你的用户身份运行。一条箭头从 hub 指向 Web UI：Web UI 的代码由 hub 下发，用它就是信任这个 hub 的运营者；CLI 和 SDK 的代码是你自己装的">
</p>

- 会话历史存在**你的机器**（daemon）上，不在 hub。daemon 和每个客户端之间走 **Noise 端到端加密**，hub 看得到的是元数据：哪个设备连哪个设备、什么时候、多少字节，加上设备名、账号标识这类账号层信息。压缩消息的字节数也反映内容的可压缩程度
- **[平台插件](docs/spec/integrations.md)以你的系统用户身份运行。** 只安装信任的代码。本机凭据靠文件权限保护。通知和回复会发到所选平台。在线透传要求节点在线。若选择托管接收，即使节点在线，独立接收服务也能读到完整回调、使用入站验证密钥。回调加密暂存到节点确认，最长 48 小时。会话的端到端加密不覆盖第三方回调
- **Web UI 的代码由 hub 下发**。一个恶意或被入侵的 hub 可以下发改过的 JavaScript，读走浏览器里的密钥和明文。所以用 Web UI 就是信任那个 hub 的运营者。隐私敏感的场景请**自建 hub**，或者用 **CLI / SDK**（代码是你自己装的）。本地直连（缺省关）只改变同一台机器上的浏览器和节点之间流量走哪里，Web UI 的代码仍由 hub 下发
- **判断后端只有你配了才用**。配了之后，Twin 和规则提炼会把清单项、规则和会话摘录发给它：`api` 后端由 daemon 经 HTTPS 直接发给你配置的模型服务，不经 hub；`agent` 后端由本机的 agent CLI 发给它自己的模型服务
- **镜像只有你建立了连接才用**。建立之后，项目所在节点上的会话可以用另一个节点上的 agent：会话里读到的文件、命令输出和你的消息会进到那个节点上的 agent 进程，并经那边的登录发给模型提供方；那边的 agent 能不经审批读会话工作目录里的文件（`.git` 里面的除外）和当前提交的 git 历史，写文件和跑命令按会话的权限模式审批。其中「自动」模式由那边 agent 自己的审查器放行命令，不再逐条问你；它只在你对那条连接打开了「信任对方的审查器」之后才有（缺省关），这台节点核实不了审查器做了什么。流程的角色也可以用这样的 agent，一次运行会自己接连开很多个这样的会话。两个节点之间仍是端到端加密，hub 只看到元数据
- **人开始流程之后，daemon 可以无人值守地在运行专用的 worktree 里启动 agent，并在运行分支上提交检查点。** 声明的上游输出可以进入下游提示。daemon 不执行 push；要让角色的 agent 在没有「不 push、不开 PR」护栏的情况下运行，开始请求必须明确给该角色 `no_push: false`。流程内容经 Noise 传输，hub 只看到元数据。`flow_waiting` 通知只额外带类别和不透明的 `todo_<id>`。见[流程规格](docs/spec/daemon.md#30-流程)。
- **你在会话里让 agent 派发清单项或开始流程运行时，节点会接受。** 会话里的 `anycon todo run` 和 `anycon flow run`，节点只在这个会话当前这一轮是人发消息开的、还在进行时接受，记成那个人经这个会话做的，并且不能用跳过审批的模式。节点不知道你说了什么；拦住不该有的运行的，是这个会话自己对这条命令的审批。这是护栏，不是边界。anycon 没有为此往你的会话里加任何说明：它写给 agent 的文字都列在[规格](docs/spec/daemon.md#31-anycon-写给-agent-的文字)里。
- **流程可以执行在机器上定义的检查命令，也可以调用节点的判断后端。** `check` 步骤执行的命令只能由机器主人在节点所在的机器上定义；它以 daemon 用户的权限执行，不经过 agent 的权限审批和沙箱，跑的可能是 agent 刚写的测试。另一台节点的主人在那台机器上打开远程检查之后（缺省关），`check` 步骤也可以放到那里执行：那台节点在运行的代码上执行它自己定义的命令，代码经端到端加密的通道传过去。`judge` 步骤和流程的起草会把清单项的文字、引用的步骤输出、返工运行里你写的修改要求或你写的描述交给节点配置的判断后端；后端是 `api` 种类时由 daemon 直接发给那个模型服务，不经 hub。见[隐私模型](docs/privacy.zh-CN.md)。

这里只是要点。全文在 [docs/privacy.zh-CN.md](docs/privacy.zh-CN.md)：账号里存了什么、hub 的管理员看得到什么和能做什么、浏览器里存了什么、配对短码、dev server 预览、已配对设备能改哪些节点设置、daemon 检查和安装更新时联系谁，以及 MCP、清单、流程、规则、Twin、Twin 连接、镜像和远程检查各自的确切限制。威胁模型见 [docs/architecture.md § 5.6](docs/architecture.md#56-威胁模型) 和 [SECURITY.md](SECURITY.md)。

</details>

[隐私模型全文](docs/privacy.zh-CN.md) · [安全政策](SECURITY.md)

### 自建 hub

```bash
docker run -d --name anycon-hub -p 127.0.0.1:8900:8900 -v anycon-data:/data \
  -e ANYCON_PUBLIC_URL=https://hub.your-domain.com ghcr.io/anycon-ai/hub:2027.1.0
docker logs anycon-hub
```

首次启动时，日志会打印一次管理员 token。示例只在本机开放 HTTP 端口，请在同一台机器上配置 TLS 反向代理。运行 `anycon init` 时填入你的 `ANYCON_PUBLIC_URL`，用管理员 token 登录。反向代理配置见[自建指南](https://anycon.ai/zh/docs/self-host/)，备份、升级和多用户模式见[部署文档](docs/deploy.md)。

<details>
<summary>支持的平台、镜像标签、从源码构建</summary>

- `anycon` 支持 macOS（Apple 芯片和 Intel）、Linux（x86_64 和 arm64，glibc 2.35 及以上）和 Windows（x64，Windows 10 1809 及以上）。安装脚本装到 `~/.local/bin`；Windows 上装到 `%LOCALAPPDATA%\Programs\anycon\bin` 并加进 PATH，不需要管理员权限。
- `anycon service install` 在 macOS 上注册 launchd 服务，在 Linux 上注册 systemd 用户服务，在 Windows 上注册一个登录时启动 daemon、没有控制台窗口的计划任务。
- 自更新（macOS 和 Linux，用安装脚本装的）从 GitHub 下载发布包，离线校验构建来源证明，等没有会话在跑时才重启；新版启动失败就还原二进制和数据库迁移。以 root 运行时不可用。已有的、没有安装标记的独立二进制，在本机运行 `anycon update` 并确认后纳入自更新。见 [docs/spec/daemon.md § 24](docs/spec/daemon.md#24-更新检查)。
- 每个 [GitHub Release](https://github.com/anycon-ai/anycon/releases) 也附带预构建的二进制、校验和与构建来源证明。
- hub 镜像有 `linux/amd64` 和 `linux/arm64` 两种架构，标签是 `<版本>` 和 `latest`。生产环境请钉住版本。0.6.8 之后，hub 连同 Web UI 有自己的版本号，格式是「年.月.当月第几次」，如 `2027.1.0`。它不能和 `anycon` 的版本号比较，每版 hub 会写明支持哪些版本的 `anycon`。
- 从源码构建：在克隆下来的仓库里跑 `cargo install --path crates/cli --locked`（需要较新的 stable Rust 工具链；Windows 上再装一个服务用的、没有控制台窗口的启动器：`cargo install --path crates/windows-launcher --locked`），hub 镜像用 `docker build -f docker/hub.Dockerfile -t anycon-hub .`。

</details>

## 文档

[接入 GitHub、GitLab、飞书和 Telegram](docs/integrations.md) · [编写平台插件](docs/spec/integration-plugins.md)

[使用指南](https://anycon.ai/zh/docs/) · [CLI](https://anycon.ai/zh/docs/cli/) · [TypeScript SDK](packages/sdk/README.zh-CN.md) · 更新日志：[anycon](CHANGELOG.md)、[hub 和 Web UI](CHANGELOG-hub.md) · [路线图](docs/roadmap.md)

<details>
<summary>更多界面截图和功能</summary>

<table>
<tr>
<td width="50%"><strong>会话与审批</strong><br><img src="docs/assets/readme/zh/session.webp" width="100%" alt="Web UI 里的一个 Claude Code 会话：左边是项目树，对话里有内嵌的 diff、工具调用和已批准的请求"></td>
<td width="50%"><strong>工作树与改动</strong><br><img src="docs/assets/readme/zh/changes.webp" width="100%" alt="会话的「改动」标签：agent 在它的分支上改了哪些文件，以及其中一个文件的 diff"></td>
</tr>
<tr>
<td width="50%"><strong>待处理与清单</strong><br><img src="docs/assets/readme/zh/inbox.webp" width="100%" alt="「待处理」页：一条等批准的命令在列表旁边展开，下面是一项做完等验收的清单项"></td>
<td width="50%"><strong>命令行</strong><br><img src="docs/assets/readme/zh/cli.webp" width="100%" alt="终端里对一个项目运行 anycon new：agent 的工具调用和它的回答"></td>
</tr>
</table>

还可以搜索会话、浏览项目文件、附加图片和按空间管理节点。CLI 和 SDK 都能驱动会话。MCP 服务让其他 agent 搜索和操作会话，不提供审批工具。

</details>

<details>
<summary>CLI 和 SDK 示例</summary>

先在运行 daemon 的机器上执行 `anycon pair` 获取配对码。再到另一台电脑上运行以下命令，把示例中的配对码和 `my-app` 换成你的配对码和项目名。

```bash
anycon connect https://hub.anycon.ai --code 7K3P-Q2MX-4FWD-H8RT
anycon new --agent claude-code --project my-app "跑一下测试，把失败的修了"
```

[TypeScript SDK](packages/sdk/README.zh-CN.md) 配对后，可以列出内置模板和自建流程，查看每个流程最多会派发多少次会话。把 `mac-mini` 换成你的节点名。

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
<summary>架构、协议和开发命令</summary>

[架构](docs/architecture.md) · [协议](docs/protocol.md) · [功能规格](docs/spec/) · [部署](docs/deploy.md) · [决策记录](docs/decisions.md)

工具链版本钉在 [`mise.toml`](mise.toml)（Rust、bun、Node、just）。

```bash
bun install
just gen-wasm && bun run --cwd web build   # 首次：Noise wasm + Web UI（嵌入 hub）
just dev     # hub :8900 + daemon（mock agent）+ Web dev server :5173
just test    # Rust + TypeScript 测试
just lint    # fmt、clippy、oxlint、typecheck
just e2e     # Playwright：真实 hub + daemon + Web UI
```

</details>

## 加入 Anycon 社区

- 如果 Anycon 让你可以放心离开电脑，欢迎给仓库点个 **Star**。
- [在 X 上关注 @Anyconai](https://x.com/Anyconai)，看产品演示和版本更新。
- [报告问题或建议新功能](https://github.com/anycon-ai/anycon/issues)。安全问题请通过[私密渠道](SECURITY.md)报告。
- [参与贡献](CONTRIBUTING.md)。协议和 API 在次版本之间仍可能变化。

## 开源许可

[Apache-2.0](LICENSE)
