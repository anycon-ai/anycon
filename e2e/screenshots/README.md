# README 截图

`docs/assets/readme/<语言>/` 里的图由这里的脚本生成：真实的 hub + daemon + Web UI，会话是真实的 Claude Code 会话，不是 mock。界面改了、或者想换示例内容时重新跑一遍。它不属于 CI，也不是测试。

## 前提

- `claude`（Claude Code）在 `PATH` 里并且已经登录。**会话用的是你这台机器上的 Claude Code 账号，会消耗它的额度**（一种语言大约七个短会话）
- `cwebp`（`brew install webp`），把 PNG 编码成 WebP
- 构建好的二进制和 Web UI，顺序同 e2e：

```bash
just gen-wasm && bun run --cwd web build
touch crates/hub/build.rs && cargo build -p anycon-hub -p anycon-cli
bun run --cwd e2e install:browsers
```

## 跑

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
| `compose` | 只用已有的原始图合成首图、三联手机图和终端图，编码后写进 `docs/assets/readme/<语言>/`。不需要 hub 在跑 |
| `down` | 停掉 hub 和 daemon |

调版式（`frames.ts`）只需要反复跑 `compose`；换截图的页面或位置跑 `shoot`。两者都不会再开新会话。注意 `shoot` 要求 daemon 一直没停过：停过之后，等审批的那条请求和预览会话起的 dev server 都不在了，要删掉 `SHOTS_ROOT` 从 `sessions` 重来。

环境变量：

| 变量 | 缺省 | 说明 |
|---|---|---|
| `SHOTS_LANG` | `en` | `en` 或 `zh`：界面语言和提示词 |
| `SHOTS_ROOT` | `<系统临时目录>/anycon-screenshots/<语言>` | hub 数据、daemon 的 `ANYCON_HOME`、浏览器配置、日志、原始截图。删掉它就是重来 |
| `SHOTS_WORKSPACE` | `<SHOTS_ROOT>/workspace` | 示例 workspace。它的绝对路径会出现在截图里（工具调用、工作目录），想要一个短而中性的路径就单独指定；两种语言要用同一个路径时，跑完一种先把目录挪走 |
| `SHOTS_HUB_PORT` | `18900` | hub 的端口 |
| `SHOTS_OUT` | `docs/assets/readme/<语言>` | 输出目录 |

## 文件

- `workspace/`：示例项目的模板，一家虚构的陶瓷店的八个仓库。`seed.ts` 把它们复制出去、各建成一个有几次提交的 git 仓库
- `content.ts`：两种语言的提示词、清单项、设备名
- `capture.ts`：流程和每一张截图
- `frames.ts`：合成图的版式

## 权限请求怎么答

脚本替你点「允许」，但只在两种情况下（`capture.ts` 的 `mayApprove`）：

- 修改文件，而且文件在示例 workspace 里
- 在示例 workspace 里运行白名单上的命令（`SAFE_COMMANDS`：跑示例项目的测试、起示例的 dev server、请求本机回环地址的 `curl`）

别的请求（包括计划和提问）留着不答，脚本报错停下。到 Web UI（`http://127.0.0.1:18900`，管理员 token 在 `capture.ts` 里）看一眼，自己答复，或者改白名单，再跑一遍同一步。agent 每次的做法不完全一样，遇到一两次是正常的。

`content.ts` 里标了 `leavePending` 的会话故意停在第一条权限请求上：手机截图和「待处理」要用它。

## 截图里不出现什么

- 会话信息面板里的「用量限额」卡片：那是运行脚本的人自己 agent 账号的数据，截图前用样式藏掉
- 账号显示名改成 `content.ts` 里的名字；示例仓库的提交作者是虚构的；hub 用管理员 token 登录，没有邮箱
