# README 截图

`docs/assets/readme/<语言>/` 里的配图分为官网演示和本地实拍两组。

## 官网演示配图

以下配图使用 [Anycon 官网](https://anycon.ai/)的演示场景和仓库里的 Logo。运行下方命令可一次生成中英文两个版本。需要联网、Chromium 和 `cwebp`，无需启动 hub、daemon 或 agent。

| 文件 | 内容 |
| --- | --- |
| `banner.webp` | 首屏横幅，手机通过 Anycon 同时连接 Mac mini 和 Windows 笔记本，主机配图来自本目录的 `mac-mini.webp` 和 `windows.webp` |
| `mobile.webp` | 手机三联图，展示 Twin 分拣、待处理和改动 |
| `flow.webp` | CSV 导出示例，展示计划审批、实现、审查、返工和验收 |
| `machines.webp` | 远程检查示意图，左侧用官网的改动界面，右侧的 Linux 终端为示例输出 |

```bash
bun install
bun run --cwd e2e install:browsers
bun e2e/screenshots/showcase.ts
# 用包含最新演示的本地网站构建取图
SHOTS_SITE=http://localhost:4321 bun e2e/screenshots/showcase.ts
```

`showcase.ts` 读取官网的中英文页面，按 `data-win` 选定演示时刻，再用仓库里的 Logo 和本机字体排版。中文需要系统有简体中文字体。官网调整演示后，请核对 `screens()` 里的时间点和选择器，检查两种语言的配图内容是否完整。首屏下方的 `hero.webp` 审批动图由下面的本地录制步骤生成。

## 本地实拍截图

其余截图使用本地运行的 hub、daemon 和 Web UI。0.6.3 这一组使用示例仓库和测试适配器回放的会话数据，工作区路径用示例路径代替。以下默认命令会实际调用 Claude Code，回复、工具步骤和耗时会随会话变化。界面或示例内容有变化时手动运行脚本。CI 不会执行这些步骤。

### 前提

- `claude`（Claude Code）在 `PATH` 里并且已经登录。**会话用的是你这台机器上的 Claude Code 账号，会消耗它的额度**（一种语言大约七个短会话）
- `cwebp` 和 `img2webp`（都在 `brew install webp` 里），把 PNG 编码成 WebP 和动图
- 构建好的二进制和 Web UI，顺序同 e2e：

```bash
just gen-wasm && bun run --cwd web build
touch crates/hub/build.rs && cargo build -p anycon-hub -p anycon-cli
bun run --cwd e2e install:browsers
```

### 运行

```bash
SHOTS_LANG=en bun e2e/screenshots/capture.ts all
SHOTS_LANG=zh bun e2e/screenshots/capture.ts all
```

`all` 依次做 `up`、`sessions`、`shoot`、`down`，每一步也可以单独跑；结果记在 `<SHOTS_ROOT>/state.json`，重复跑会跳过做完的部分：

| 步骤 | 做什么 |
|---|---|
| `up` | 建示例 workspace，起 hub 和 daemon（脱离脚本进程，一直跑到 `down`） |
| `sessions` | 配对一个桌面浏览器，按 `content.ts` 开会话、记清单项、派发一项、跑一条 CLI 命令 |
| `shoot` | 桌面和手机两个浏览器截图（原始图在 `<SHOTS_ROOT>/raw/`），然后做 `compose` |
| `compose` | 只用已有的原始图合成审批场景静态图（`hero.webp`）、会话、审批和清单三联手机图（`phone.webp`）和终端图，再出隐私模型图，编码后写进 `docs/assets/readme/<语言>/`。不需要 hub 在跑 |
| `diagram` | 只出隐私模型图 `privacy.webp`：版式在 `frames.ts`，文字在 `content.ts`，不用截图，也不需要 hub、daemon 和 `claude`，不消耗额度。`compose` 最后也会做它 |
| `record` | 可选，不在 `all` 里。在手机视图里真实走一遍「待处理是空的 → 权限请求到了 → 点开会话 → 点允许 → agent 做完」，逐帧截图，合成动图覆盖 `hero.webp`。要先跑过 `shoot`（背景里的桌面窗口用它截的图），hub 和 daemon 由它自己起 |
| `down` | 停掉 hub 和 daemon |

调版式（`frames.ts`）只需要反复跑 `compose`；换截图的页面或位置跑 `shoot`。两者都不会再开新会话。注意 `shoot` 要求 daemon 一直没停过：停过之后，等审批的那条请求和预览会话起的 dev server 都不在了，要删掉 `SHOTS_ROOT` 从 `sessions` 重来。

`record` 每录一条都新开一个会话，而且不保证一条就成：agent 的第一条请求脚本批不了时，那个会话被删掉重开（最多 4 次，每次只多花 agent 的头一两步）；中途有请求被拒的那一条画面里会留下被拒的记录，脚本会重录（最多 3 条，用第一条干净的）。所以一次 `record` 可能用掉好几个会话的额度，账号的用量接近上限时不要跑。

环境变量：

| 变量 | 缺省 | 说明 |
|---|---|---|
| `SHOTS_LANG` | `en` | `en` 或 `zh`：界面语言和提示词 |
| `SHOTS_ROOT` | `<系统临时目录>/anycon-screenshots/<语言>` | hub 数据、daemon 的 `ANYCON_HOME`、浏览器配置、日志、原始截图。删掉它就是重来 |
| `SHOTS_WORKSPACE` | `<SHOTS_ROOT>/workspace` | 示例 workspace。它的绝对路径会出现在截图里（工具调用、工作目录），想要一个短而中性的路径就单独指定；两种语言要用同一个路径时，跑完一种先把目录挪走 |
| `SHOTS_HUB_PORT` | `18900` | hub 的端口 |
| `SHOTS_WALLPAPER` | 无 | 可选的 JPEG、PNG 或 WebP 壁纸路径。默认使用 `frames.ts` 的浅蓝渐变背景 |
| `SHOTS_OUT` | `docs/assets/readme/<语言>` | 输出目录 |

### 文件

- `workspace/`：示例项目的模板，一家虚构的陶瓷店的八个仓库。`seed.ts` 把它们复制出去、各建成一个有几次提交的 git 仓库
- `content.ts`：两种语言的提示词、清单项、设备名，以及隐私模型图上的文字
- `capture.ts`：流程和每一张截图
- `frames.ts`：合成图的版式

### 权限请求怎么答

脚本替你点「允许」，但只在两种情况下（`capture.ts` 的 `mayApprove`）：

- 修改文件，而且文件在示例 workspace 里
- 在示例 workspace 里运行放行的 shell 命令（`commandAllowed`）。命令先拆成段（`;`、`&&`）和管道的节（`|`），每一节都得放行：跑示例项目的测试、起示例的 dev server、请求本机回环地址的 `curl`，或者只读的查看（`git status` / `log` / `diff` / `show` / `ls-files`，跟相对路径的 `cat`、`ls`、`head`、`tail`、`wc`，`grep`，`echo`）。带 `$`、反引号、重定向到文件、`||`、`&` 的命令整条不批，`sed`、`rm`、`git commit` 这类也不在里面

别的请求（包括计划和提问）留着不答，脚本报错停下。到 Web UI（`http://127.0.0.1:18900`，管理员 token 在 `capture.ts` 里）看一眼，自己答复，或者改 `capture.ts` 里的规则，再跑一遍同一步。agent 每次的做法不完全一样，遇到一两次是正常的。

`content.ts` 里标了 `leavePending` 的会话故意停在第一条权限请求上：手机截图和「待处理」要用它。

### 截图里不出现什么

- 运行脚本的人自己 agent 账号的数据，截图和录制前用样式藏掉：会话信息面板里的「用量限额」卡片，和 agent 在会话里发的「接近 / 达到用量上限」提示
- 账号显示名改成 `content.ts` 里的名字；示例仓库的提交作者是虚构的；hub 用管理员 token 登录，没有邮箱
