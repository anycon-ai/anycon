# CLI 功能规格

> `anycon` 一个二进制，daemon 和 CLI 合一（[ADR-17](../decisions.md#adr-17-daemon-与-cli-合一)）。本文列出全部子命令、它们走哪条通道、输出约定。

## 1. 两类命令，两条通道

| 类别 | 例子 | 通道 |
|---|---|---|
| **本机管理** | `init` `daemon` `service` `pair` `passwd` `doctor` `devices` `audit` `export` `import` | 本机 Unix socket `~/.anycon/daemon.sock`（Windows：命名管道 `\\.\pipe\anycon-<hash>`，ADR-42），JSON-RPC，和内层协议同一套方法，另加几个只在本机可用的方法（`local.status`、`local.rename_device`、`local.config_reload`、`local.pair_outcome`、`local.export`、`local.import`、`local.set_client`，经 hub 调用一律 `forbidden`）。socket 权限 0600（命名管道：属主和 DACL 都是当前用户，客户端连上后核对属主），不需要 Noise，不经过 hub |
| **客户端** | `nodes` `agents` `projects` `ls` `new` `send` `attach` `approve` `todo` `mcp` | 作为一台设备经 hub 连到目标 daemon，Noise E2E，和 Web / SDK 完全一样 |

`local.set_client { client: "cli" | "mcp" }`：本机连接自报客户端种类（固定枚举，别的值 `invalid`），daemon 据此把这条连接之后的审计设备名记成 `local-cli`（缺省）或 `local-mcp`（`anycon mcp` 用，§ 3.7）；只影响这一条连接，只是标注、不改变权限。

客户端命令的目标节点恰好是本机 daemon 时（`--node` 省略且本机有 daemon，或 `--local`），自动走 socket，不绕 hub。这样在 Mac mini 上 `anycon send "跑测试"` 在断网时也能用。

CLI 作为客户端设备的密钥和 device token 存在 `~/.anycon/client/<hub-host>/`，每个 hub 一套；首次用 `anycon connect` 配对（短码）或接入（登录账号，§ 3.3）。

## 2. 目录与配置

```
~/.anycon/                      ANYCON_HOME 可改
├── config.toml                 daemon 配置，见 daemon.md § 3
├── daemon.db                   会话、消息、附件、FTS、审计
├── keys/
│   ├── node.key                daemon 的 Noise 静态私钥，0600
│   ├── device-token            hub 签发的设备 token，0600
│   └── device-token-issued-at  这个 token 的签发时间（Unix 毫秒），0600，见下
├── peers.json                  已配对客户端的公钥和名称
├── daemon.sock                 本机 CLI 通道（Windows 上是命名管道，不在这个目录里）
├── logs/daemon.log             滚动，默认保留 7 天
├── blobs/                      附件
├── update-install.json         安装和回滚状态，0600
├── update-check.json           更新检查上次的时间和结果（daemon.md § 24），0600
├── client/<hub-host>/          CLI 作为客户端设备时的密钥和 token
└── twin/                       Twin 设备（这个节点的 Twin 去使用别的节点时的身份，daemon.md § 27.1）：密钥、device token、已配对的节点，格式同 client/<hub-host>/，只有 daemon 进程读写
```

Windows 上 `~` 是 `%USERPROFILE%`。没有权限位：`anycon init` 和 daemon 启动时给数据目录设一份只有当前用户、SYSTEM 和 Administrators 能访问的受保护 DACL，里面的文件继承它；上面写着 0600 的文件靠的就是它。

**设备 token 轮换**（hub 侧规则见 [hub.md § 5](hub.md#5-设备与设备-token)；daemon 的做法见 [daemon.md § 15](daemon.md#15-连接与可靠性)）。`device-token` 签发满 30 天就换一个，缩短泄露的 token 的有效期；签发时间记在同目录的 `device-token-issued-at`（十进制 Unix 毫秒，0600）。daemon 的 `keys/` 和 CLI 作为客户端设备的 `client/<hub-host>/` 各有一对。

- daemon：认证之后马上检查，满 30 天就发 `rotate_token`；没回执就 75 秒后重发（头 3 次），之后每小时一次；回执先落盘（先 token、后签发时间，各自原子替换）再用于之后的重连
- CLI（`client/<hub-host>/`）：只有**连节点的命令**（`anycon agents`、`send`、`attach` 等一切走 hub 的客户端命令）轮换：连上 hub、认证成功之后，token 满 30 天（没有 `device-token-issued-at` 的旧状态、或记的时间在「未来」也算）就在**第一帧**发 `rotate_token`，**不等回复**，命令照常往下走；回执在后面的任何一次读里被截下来落盘，所以不会拖慢命令，老 hub（不认识这条消息、不回复）也不会让命令多等。hub 在转发后面的任何帧之前先发回执，命令不可能读到后面的东西却漏掉它。`anycon nodes` 只读一下在线列表就断开，不轮换（发出请求就断开的话，hub 换了新 token 却没人收）。本机 daemon（走 socket）的命令不涉及 hub，不轮换。CLI 是一次性进程，不重发：请求被当作「太频繁」忽略的这次，下一条命令再试。回执丢了（连接在回执送到之前断了）就不行：下一条命令用的还是旧 token，60 秒宽限内连得上，但用旧 token 认证的连接不能轮换（hub.md § 5），宽限一过要 `anycon connect` 重新配对
- 回执写不进磁盘（目录只读、磁盘满）：命令照常做完，stderr 上打一条 `warning:`，说明旧 token 一分钟内失效、下一条命令要 `anycon connect` 重新配对
- 配对 / 接入拿到新 token 时同时写入签发时间；`anycon init --force`（daemon）和 CLI 丢弃失效身份时（`connect` 发现已存的 token 被 hub 判为 `invalid` / `revoked`）会一并删掉它
- 被别人抢先轮换的后果（旧 token 60 秒后失效，要重新配对并吊销旧设备）见 hub.md § 5

更新相关配置可以用 `anycon config get <key>` 查看、用 `anycon config set <key> <value>` 在本机热加载。

| 键 | 缺省 | 用途 |
|---|---|---|
| `update.check` | `true` | 定期向 anycon.ai 查询版本 |
| `update.auto` | `false` | 有已知新版时自动安装（安装脚本版） |
| `update.remote` | `true` | 允许普通已配对设备触发安装 |

## 3. 子命令

### 3.1 安装与运行

| 命令 | 说明 |
|---|---|
| `anycon init [--hub <url>] [--workspace <dir>] [--name <node-name>] [-y\|--yes] [--force]` | 生成 `config.toml` 和 Noise 密钥，创建 workspace 主根（含 `.trash/`、`.scratch/`）。额外的 workspace 根用 `anycon config set workspace.extra_roots '["/mnt/ext/projects"]'` 加（[ADR-45](../decisions.md#adr-45-多个-workspace-根)，启动时读，要重启）。**非交互**（带 `--yes`、stdin 不是终端，或 `--json`）：不提问，没给的项用缺省——workspace `~/anycon`、节点名取主机名；**不给 `--hub` 就不配置 hub**（`--yes` 不会缺省成公共 hub）。**向导**：交互时，只要 hub / workspace / 节点名有一项没用参数给出就运行（三项都给了就和非交互一样，不提问，也不问后续）。提示和说明在 stderr，结果在 stdout。先一段说明（回车取方括号里的值），然后只为没给的项各一步，按实际要问的项编号（「Step 1 of 2」），每步一到三行解释：① hub，缺省 `https://hub.anycon.ai`（公共 hub），说明 hub 的作用、自建 hub 填它的地址，隐私说法按 [ADR-32](../decisions.md#adr-32-如实声明web-客户端代码由-hub-下发)：hub 看得到元数据、Web UI 的代码由 hub 下发；用 `setup::init` 同样的检查校验（另外不收带空白的值），不合法就说原因再问；输入 `none`（不区分大小写）表示不配置 hub，以后用 `anycon config set hub.url <url>` 加上、再重启 daemon；② workspace，缺省 `~/anycon`，它下面一级的每个文件夹是一个项目，不存在就创建；③ 节点名，缺省主机名，这台机器在 Web UI 里显示的名字。之后汇总三项（workspace 显示展开后的路径）并问 `Write this configuration? [Y/n]`，回答 `n` 就中止（退出码 1），什么都不写。参数给出的 `--hub` 在提问之前校验。写好之后照常打印结果和下面的提示，只是不打印「Next: …」那一行，接着问 `Start the daemon now and at every login? [Y/n]`（说明会为当前用户注册后台服务，不需要管理员权限）：选否就打印「Next: …」那一行，退出码 0；选是就 `anycon service install`，等本机通道能应答（最多 20 秒），配置了 hub 再等 daemon 连上 hub（`node.stats` 的 `hub_connected`，最多 30 秒，失败时带上 daemon 记下的最后一个错误）；任一步失败或超时，说明配置已经写好、哪一步失败，以及接下来跑 `anycon doctor`、`anycon service install`、`anycon pair`，退出码沿用那一步的（装服务失败 1，超时 3）。连上之后说明在浏览器里打开 hub 地址、登录、输入短码，问 `Pair a browser now? [Y/n]`：选是就运行缺省参数的 `anycon pair`（16 位短码，等配对完成）并以它的结果结束，选否就提示以后用 `anycon pair`。没配置 hub 时不问配对，说明原因和怎么加 hub。是 / 否提示：回车取缺省，只认 `y` / `yes` / `n` / `no`（不区分大小写），别的都重问（粘贴进来的命令不会被当成回答）。任何提示处输入结束（Ctrl-D、stdin 关闭）都报错退出；配置还没写的话什么都不写。已初始化则拒绝，除非 `--force`（交互时先确认重新初始化将使所有已配对设备失效；确认之后，没给的项照样走向导，缺省取现有 `config.toml` 里的 hub 地址、workspace 主根和节点名，读不了就用上面的缺省；现有配置没有 hub 时 hub 一步的缺省是 `none`）。结束时提示一句：daemon 跑起来后可以用 `anycon passwd` 设节点口令，出门在外、手边没有已配对设备时用它解锁这台节点（ADR-36）；再打印一行英文说明更新检查：daemon 每天问一次 anycon.ai 有没有新版本（发送版本、系统和架构，anycon.ai 看得到 IP 地址），以及关法 `anycon config set update.check false` 或 `ANYCON_UPDATE_CHECK=0`（[daemon.md § 24](daemon.md#24-更新检查)） |
| `anycon daemon [--foreground]` | 前台运行。默认即前台，日志到 stderr；由 launchd / systemd / Windows 计划任务托管时也是这个命令。没有 daemonize 选项，后台化交给服务管理器。隐藏参数 `--home <dir>` 代替 `ANYCON_HOME`（Windows 计划任务设不了环境变量） |
| `anycon service install \| uninstall \| start \| stop \| restart \| status` | 注册为用户级 launchd（macOS）/ systemd user unit（Linux）/ 当前用户的计划任务 `anycon`（Windows，登录时启动，不需要管理员权限，见下）。`install` 后自动 `start`，开机自启。`status` 显示进程状态和最近日志 |
| `anycon doctor` | 诊断，见 § 5 |
| `anycon version` | 版本、协议版本、平台 |
| `anycon update [--check] [-y\|--yes] [--now]` | 显式检查正式新版（即使日常检查关闭）。`--check` 只显示。`-y` 跳过确认，`--now` 不等空闲。daemon 在线就经本机 socket 触发，离线就由 CLI 完成替换、下次启动时验证健康。独立安装缺少标记时，可由本机用户确认认领，更新健康提交后才补写标记。Homebrew、Cargo、开发构建、只读路径、root 和不支持的平台给升级说明（[daemon.md § 24](daemon.md#24-更新检查)） |

**Windows 的服务**（[ADR-42](../decisions.md#adr-42-windows命名管道job-object计划任务)）：`install` 注册当前用户的计划任务 `anycon`——登录时启动、失败后每分钟重试、不限运行时长、用电池时照常运行，以登录用户的交互令牌运行（agent 要用用户的凭据）。任务运行和 `anycon.exe` 同目录的 `anyconw.exe`（GUI 子系统的小启动器），它以隐藏的控制台运行 `anycon.exe daemon --foreground`；找不到 `anyconw.exe` 时直接运行 `anycon.exe` 并提示会有控制台窗口。`stop` / `restart` 先触发 daemon 的停止事件让它优雅退出，15 秒内没退出再 `schtasks /End`（强制结束，agent 随 job 一起被清掉）。`status` 不解析 `schtasks` 的输出（按系统语言本地化）：「已注册」看 `schtasks /Query` 的退出码，「在跑」看本机通道连不连得上。

### 3.2 配对与设备（本机管理）

| 命令 | 说明 |
|---|---|
| `anycon pair [--short] [--qr] [--name <hint>] [--no-wait]` | 让 daemon 发起配对，打印短码和配对链接。**短码由 daemon 本地生成，不发给 hub**。默认 16 位 `XXXX-XXXX-XXXX-XXXX`（约 79 bit）；`--short` 生成 8 位 `XXXX-XXXX`（约 40 bit），只适合在**自建 hub** 上手输——hub 地址不是本机 / 私网时 CLI 会在 stderr 警告（恶意 hub 可以拿 `match_id` 离线穷举 8 位短码，[ADR-29](../decisions.md#adr-29-短码不经过-hub)）。`--long` 保留为兼容的无操作。链接是 `<hub.url>/pair#code=<短码>`，短码在 URL fragment 里；`--qr` 在终端把链接渲染成二维码。两端各做一次 Argon2id（约 0.1–0.3 s）派生撮合 id 和 PSK。阻塞直到配对完成、hub 拒绝这次配对或 5 分钟超时，完成后打印新设备名；`--no-wait` 打印完短码就返回。**hub 拒绝时马上停下**：daemon 记下 hub 的 `pair_failed`（或配对中途的看门狗超时），CLI 每秒用 `local.pair_outcome { expires_at_ms }`（`expires_at_ms` 就是这次 `node.pair_begin` 返回的值，所以别的配对留下的失败不会被认成这一次的）问一次，问到就退出并在 stderr 写原因，不再干等到短码过期。老版本的 daemon 没有这个方法（回「找不到方法」）：CLI 第一次得到这个回答就不再问，只等设备出现；别的错误只记 debug 日志（`ANYCON_LOG=debug`），下一秒再问。退出码和原因：`quota`（配对收尾时账号的设备数或节点数到了上限，`multi`）、`timeout`（新设备没在限时内完成）、`peer_gone`（新设备中途掉线）、`rate_limited`、`not_found`（hub 已不认这个短码）→ 1；`replaced`（同一个 daemon 上又开始了新的配对：网页的「添加设备」或另一个 `anycon pair`，这个短码作废了）→ 1；`forbidden`（两台设备属于不同账号）→ 5；`twin_not_allowed`（加入方是 Twin 设备：普通短码不接受它，[daemon.md § 27.2](daemon.md#272-建立和断开)）→ 5。stderr 是 `error: <原因>: <说明>`。daemon 没连上 hub 时立即退出（退出码 3）；hub 在登记短码时就拒绝（`node.pair_begin` 回 `busy` + `data.reason`：账号今天的配对名额用完了是 `quota`，被限速是 `rate_limited`；`forbidden`）时，和下面 hub 拒绝配对一样处理：同样的原因和退出码（`quota` 的说明不同：登记时它只可能是每日配对次数，说名额随 24 小时滚动窗口回来、数字看「设置 → 配额」，不叫用户去移除设备；配对收尾时的 `quota` 是设备数 / 节点数，才叫用户去移除不用的设备），`--json` 时 stdout 只有 `{"failed":{…}}` 一行（没有短码），不会被当成「节点离线」。`--json`：**第一行 stdout** 是 `{"code":"XXXX-XXXX-XXXX-XXXX","link":"<hub>/pair#code=XXXX-XXXX-XXXX-XXXX","expires_at_ms":…}`（`--short` 时 `code` 是 8 位；打印后 flush，脚本读到这一行就可以去输入短码），配对完成后最后一行 `{"paired":{"device_id","name","kind"}}`；被 hub 拒绝时最后一行是 `{"failed":{"reason":"quota","message":"…"}}`（`reason` 是上面的机器可读原因），再按上面的退出码退出；超时非零退出（1）。同一个 daemon 可以再次 `pair` 加第二台、第三台设备。`--name <hint>`：配对完成后给新设备改成这个名字（新设备自己上报的名字是默认）；已知设备重新配对也能检测到完成（比较 `paired_at_ms`），等待时长取短码的有效期。在 daemon 机器上随时可以用 `anycon rename-device` 再改 |
| `anycon pair --enroll [--no-wait] [--json]` | 生成一个 6 位**接入码**（`node.enroll_code`，[ADR-36](../decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)），5 分钟有效、合计可试 3 次，新的顶掉旧的。给已经登录同一账号的新设备用：Web 的解锁页选「我有接入码」，CLI 是 `anycon connect <hub> --via code`。码走 CPace，不怕恶意 hub 离线穷举，所以 6 位就够，比 16 位短码好输。阻塞到有设备用它完成接入（打印新设备名；以 `node.security_event { device_enrolled, method: code }` 为准，别的方式的接入不算）或过期；`--no-wait` 打印完就返回。接入码本身不经过 hub，daemon 没连上 hub 时只在 stderr 警告、不退出 3；`enroll.approval = false` 时退出码 5。`--json` 第一行是 `{"code","expires_at_ms"}`，完成后最后一行 `{"enrolled":{"device_id","name","kind"}}`。不能和 `--short` / `--qr` 同用（退出码 2） |
| `anycon passwd [--stdin]` · `--clear [--yes]` · `--enable` · `--disable` · `--status [--json]` | 管理**节点口令**（ADR-36），走本机 socket。细节见表格下面 |
| `anycon devices` | 已配对客户端列表：名称、kind、公钥指纹、配对时间、最近连接 |
| `anycon revoke <device>` | 吊销（按名称或 id 前缀）。两步都做：daemon 删公钥 + 通过 hub 删路由 |
| `anycon rename-device <device> <name>` | |

**`anycon passwd`**（节点口令，[daemon.md § 15.1](daemon.md#151-账号内接入)）：

- 不带参数：设置或修改口令，交互输入两次、不回显，至少 8 个字符（`node.set_enroll_password`）。**在节点本机设的口令才算「主人口令」**（`trusted`）：它除了用来解锁新设备，还用来确认已配对设备远程放宽安全相关的设置（`node.set_config` 的 `password`、新建 API 判断后端，[daemon.md § 3](daemon.md#3-配置-configtoml)、[ADR-75](../decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）；从已配对设备上设的口令不算。已有的口令也要在本机 `anycon passwd` 重设一次才算，升级之后想用远程放宽先做这一步。设置成功时打印一句说明它也能确认设置改动。不是 TTY 时必须带 `--stdin`（从 stdin 读一行，去掉行尾换行），否则退出码 2。口令不接受命令行参数，免得进 shell 历史
- `--clear`：清除口令，之后口令解锁不可用。交互确认，`--yes` 跳过
- `--enable` / `--disable`：启用 / 停用口令解锁（`node.set_enroll_enabled`，写 `enroll.password`）。被锁定时 `--enable` 先打印最近的失败记录（`node.audit` 里的 `enroll.failed`：时间、自报的设备名），确认后解除锁定、口令接入的失败计数清零（只清这一个：主人确认的失败计数不清，它在输对或在本机重设口令时才清零，[daemon.md § 15.1](daemon.md#151-账号内接入)）
- `--status`：是否设置、状态（`enabled` / `disabled` / `locked`）、连续失败次数、下次允许尝试的时间、设置时间和设置者（`node.enroll_status`）；口令不是在本机设的（`trusted = false`）时多一行说明：它还不能用来确认设置改动，要在这里运行 `anycon passwd`
- **在 anycon 拉起的 agent 里**（环境里有 `ANYCON_AGENT`，和 `anycon mcp`、`anycon todo` 同一个判断）：设置、清除、`--enable`、`--disable` 一律拒绝（退出码 5，`forbidden`），请在自己的终端里运行；`--status` 照常。这是**护栏，不是安全边界**：agent 能清掉环境变量，也能直接发 RPC，能执行 shell 的 agent 本来也能改 `config.toml`（[daemon.md § 16](daemon.md#16-安全边界)）

每次改动 daemon 都会通知所有已配对设备并记审计；口令和它的派生值都不进日志。

### 3.3 客户端连接

| 命令 | 说明 |
|---|---|
| `anycon connect <hub-url> --code <short-code> [--name <device-name>]` | **短码配对**：把这台机器的 CLI 作为客户端设备和某个 daemon 配对，不需要登录账号。短码（16 位或 8 位，连字符可省）来自那台机器的 `anycon pair [--short]` 或 Web 的「添加设备」。握手之后 CLI 要等 daemon 经加密传输发来的 `pair.ack`，校验 `peer_id`、`node_id`、公钥指纹都对得上才把节点写进 `nodes.json`；30 秒内没收到就失败、不落盘；本地已有同 id 但公钥不同的节点时报 `key_mismatch`（退出码 4）、不覆盖，提示先 `anycon disconnect <node>` 再配对（节点名取自 `pair.ack`，清掉控制字符、按字符截断到 64，不取握手第 2 条里未经认证的名字）。`--code` 也接受整条配对链接 `…/pair#code=…`（`?code=` 兼容）。`nodes.json` / `client.key` 存在但损坏时报错退出，不会当作「没有」去生成新密钥覆盖旧的。如果已存的设备 token 被 hub 判为 `invalid` / `revoked`（被吊销、hub 丢了数据），`connect` 会丢掉旧 token 和设备 id，以全新的临时连接重新配对，不需要手动删文件 |
| `anycon connect <hub-url> [--node <name\|id>] [--via scan\|approve\|code\|password] [--email <addr>] [--name <device-name>]` | **账号内接入**（[ADR-36](../decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)）：不带 `--code` 时走这条。不需要短码，登录账号后解锁账号名下的一台节点。细节见表格下面 |
| `anycon nodes` | 这个 CLI 已配对的节点列表、在线状态 |
| `anycon disconnect <node>` | 删除本地对该节点的配对（本地删除，不吊销对端） |

**账号内接入**（`anycon connect` 不带 `--code`，消息序列见 [protocol.md § 4.4](../protocol.md#44-账号内接入)）：

1. **登录账号**。`--node` 是本地已配对过的节点（名称 / id）或完整的 32 位 hex id 时，不用列设备也不用登录。这台 CLI 已经是这个 hub 上的设备（配对过别的节点）时，先用设备 token 列设备（`GET /api/devices` 带 `Authorization: Bearer <device token>`），失败才登录。否则先 `GET /api/config` 看 `login_methods`（只认 `email` 和 `token`，`github` / `google` 要浏览器回调，CLI 忽略）：邮箱验证码（`--email` 或提示输入 → `POST /auth/email/send` → 提示输入 6 位码 → `/auth/email/verify`。hub 对绑定和没绑定的邮箱回答一样，所以提示写「如果这个邮箱绑定了账号，验证码已经发出」，不说「已发送」；格式不对的码本地挡掉、不白白用掉 hub 那边每个码 5 次的机会；`401 invalid_code` 重问，同一次登录最多错 3 次，之后退出码 5 并说明要重新运行；`429` 退出码 1，写明 `Retry-After` 的秒数）；`single` 模式也可以选 token（不回显输入 → `/auth/token`）。`multi` 的 hub 对任何邮箱都发码，验证通过时没有账号就建一个，所以用一个没注册过的邮箱登录会得到一个空账号，随后因为「账号里没有节点」退出。`/api/config` 带了 `terms_url` / `privacy_url` 时，发码之前先打印「By continuing, you agree to the Terms of Service (<地址>) and acknowledge the Privacy Policy (<地址>).」（只配了一个就只提那一个；地址打印前去掉控制字符），和 Web 登录页是同一句话；token 登录建不了账号，不打印。拿到的登录 cookie 只在内存里、不落盘，用于这一次 WebSocket 升级。hub 只在升级那一刻读 cookie，所以连上 hub（收到 `auth_ok`）就 `POST /auth/logout`，结束时不管成功失败再保证一次。两种都没开（hub 只配了 OAuth）时退出码 2，提示改用 `--code` 短码配对
2. **选节点**。`GET /api/devices` 里本账号未吊销的 daemon。`--node`（全局选项，`anycon --node X connect <hub>` 和 `anycon connect <hub> --node X` 都行）按名称或 id 前缀匹配账号里的节点；省略时只有一台就用它，多台就交互选择。列表里的名字来自 hub、未经认证，只用来选
3. **选方式**（`--via`，省略就交互选择）：
   - `scan`：在终端画二维码（和 `pair --qr` 同一套渲染），提示用已配对的手机在 Web UI 里「扫码批准新设备」
   - `approve`：向已配对设备发批准请求，提示输入对方显示的 6 位码
   - `code`：输入在已配对设备的「添加设备」或 `anycon pair --enroll` 拿到的码
   - `password`：不回显输入节点口令（Argon2id 约 0.1–0.3 s）

   码在同一次接入里最多试 3 次（输错重新提示），口令只试一次。等待批准时打印剩余时间；`Ctrl+C` 发 `enroll_cancel` 后退出（130）
4. **校验与落盘**。和短码配对一样等 `pair.ack`，校验 `peer_id`、`node_id`、公钥指纹后才写 `nodes.json`；公钥冲突同样报 `key_mismatch`（退出码 4），不覆盖；节点名取 `pair.ack` 的

只支持交互终端（邮箱验证码和批准码都要人看），不是 TTY 时退出码 2，提示脚本里用 `--code` 短码配对。退出码：码 / 口令不对、被拒绝、方式没开启、退避中、已锁定 → 5（stderr 写明原因和退避剩余时间，锁定时附上 `anycon passwd --enable`）；节点离线 → 3；`--node` 在账号里找不到或有歧义 → 2；超时、限速、配额 → 1。

**v0.1 的限制**：hub 对单个设备只允许一条连接（[hub.md § 3.1](hub.md#31-连接生命周期)，新连接以 `4001` 顶掉旧的），而经 hub 的 CLI 命令每个进程各占一条。所以同一个 `ANYCON_HOME`（同一台 CLI 设备）下，一个流式的 `new` / `attach` / `send` 还开着时，再跑 `approve` / `pending` / `cancel`，后者会把前者顶掉，前者以退出码 3 结束（目前 stderr 没有提示）。从 daemon 所在机器的终端用本机 socket（`--local`）不受影响；远程场景请顺序执行（`new --no-wait` → `pending` → `approve`）。允许同一设备多连接或让命令借道已有进程留待后续决定。被顶掉时 stderr 会说明原因（「被同一设备的另一个进程顶掉了」），并仍以 3 退出。

全局选项：`--hub <url>`（多个 hub 时指定）、`--node <name|id>`（多个节点时指定，否则用唯一的那个）、`--local`。

### 3.4 项目与 agent

| 命令 | 说明 |
|---|---|
| `anycon agents [--refresh]` | `agent.list`：每个 agent 的状态、版本、模型和选项 |
| `anycon projects` | 项目列表及推导元数据；LOCATION 列：关联项目标 `linked` 并显示路径，`missing` 的标出来；不在主根里的文件夹项目标 `root: <所在的根>`（主根下的留空）。`--json` 每项带 `root` |
| `anycon projects create <name> [--git] [--root <path>]` | `--root`：建在哪个 workspace 根下，必须是节点的某个根（`workspace.root` 或 `workspace.extra_roots` 的一项），缺省主根；本机 daemon 时相对路径按 CLI 当前目录解析，远程节点原样发。不是任何一个根 → 退出码 2（`invalid`），根现在不可用（盘没插）→ 1（`not_found`） |
| `anycon projects clone <url> [--name] [--root <path>]` | 流式打印克隆进度；`--root` 同 `create` |
| `anycon projects rename <from> <to>` · `trash <name>` | |
| `anycon projects link <path> [--name <name>]` | `workspace.link`：把本机已有目录关联为项目；`path` 相对路径按当前目录解析成绝对路径再发（远程 `--node` 时不解析，原样发，`~` 由 daemon 展开） |
| `anycon projects unlink <name>` | `workspace.unlink`：只解除关联，不删文件 |
| `anycon projects browse [<path>] [--all]` | `workspace.browse`：列可关联的目录（`--all` = `show_hidden`） |

### 3.5 会话

| 命令 | 说明 |
|---|---|
| `anycon ls [--project <p>] [--status running\|waiting\|idle\|ended] [--all]` | 会话列表，默认最近 20 条；有 worktree 的会话多一列 BRANCH |
| `anycon new [--project <p>] [--agent <a>] [--model <m>] [--thinking <id>] [--mode <id>] [-o key=value]... [--worktree \| --here] [--base <ref>] [--branch <name>] [--file <path>]... [--no-wait] ["<prompt>"]` | 创建会话并发第一条消息。带第一条消息时，创建请求遇到 `offline` 或 `timeout` 会用同一个 `message_id` 重试一次。`--file` 附任意文件（可重复，规则同 `send`；带文件时 `<prompt>` 可省）：文件先传到节点（blob 通道），第一条消息带引用；建会话失败时把已传的文件丢掉。默认跟随输出直到本轮结束（等同 `attach`），`--no-wait` 只打印会话 id。`--project` 省略则 scratch。**工作位置**（ADR-34）：`--worktree` 在新的 worktree 和分支里工作，`--here` 在项目目录本身；都不给时按节点的 `worktree.default` 先试 worktree，项目开不了（`not_worktree_ready`）就退回项目目录并在 stderr 提示一行。`--base` / `--branch` 隐含 `--worktree`；对 scratch 或不能开 worktree 的项目给 `--worktree` 直接报错（退出码 2）。跟随输出时，worktree 建好会打印一行 `worktree: anycon/x (base main)`。`--model` / `--thinking` / `--mode` 的值是 `anycon agents` 列出的 id，不做翻译；`-o` 传 agent 特定选项。环境里有非空的 `ANYCON_SESSION_ID`（在 anycon 拉起的 agent 里，ACP agent 除外）时带上 `origin_session`，新会话记下是哪个会话建的（节点上没有那个会话时丢掉，[daemon.md § 7.8](daemon.md#来源会话)）；没有对应的命令行参数 |
| `anycon fork <session> [PROMPT] [--at-turn <N>] [--worktree \| --here] [--base <ref>] [--branch <name>] [--no-wait]` | 从源会话末尾分出新会话（`session` 接受唯一前缀）；`--at-turn` 从源会话那一轮结束时的对话分叉（`anycon history --json` 里 `turn_done` 的 `turn_id`；文件不回退，daemon.md § 7.8「从某一轮结束时分叉」）。工作位置缺省随来源，用 `--here` 或 `--worktree`（`--base` / `--branch` 隐含）覆盖。源是 worktree 且未指定 `--base` 时，从源分支当时的提交开新分支，保留源会话的比较基准，未提交改动留在源 worktree。指定 `--base` 时指定的提交同时决定起点和比较基准。没有 `PROMPT` 或给了 `--no-wait` 时只打印新 id（`--json` 打印会话摘要），带第一条消息时和 `new` 一样跟随到本轮结束，并在传输错误后用同一个 `message_id` 重试一次。 |
| `anycon send <session> ["<text>"] [--image <path>]... [--file <path>]... [--no-wait]` | 续发。`--image` 附图（可重复；本地先检查文件头必须是 PNG / JPEG / GIF / WebP，原样上传，不缩放、不去 EXIF（含 GPS 位置）；长边超过 2000 px 或大于约 1.5 MiB 时在 stderr 提醒）。`--file` 附任意文件（可重复，ADR-44）：文件头认得出四种图片就按图片，否则按扩展名猜一个常见类型（`txt` `md` `csv` `html` `json` `xml` `yaml` `pdf` `zip` `gz` `tar` `svg` 和常见的源码扩展名，和 SDK 的 `uploadFile` 同一张表），猜不出来是 `application/octet-stream`；agent 原生收的类型（一般是图片）照常交给它，其余由节点存进会话工作目录的 `.anycon/attachments/<session_id>/`，并在发给 agent 的文字末尾附上路径清单（`anycon history` / 跟随输出里仍是你的原文，附件列成 `[attachment] 名字 (类型, 大小)`）。两者合计每条消息至多 20 个、合计 ≤ 20 MiB（本地检查，固定值），单个文件另受节点的 `sessions.max_attachment_bytes`（默认 10 MiB）限制，超了节点拒绝并说明是哪个文件；带附件时文字可省。旧节点（没有 `file_attachments`）只收图片。`<session>` 支持 id 前缀和 `last`（最近一个会话）。会话已归档时报错并提示 `anycon unarchive <session>`（退出码 2） |
| `anycon attach <session>` | 跟随事件流，直到 `Ctrl+C`（只断开，不取消）。权限请求在终端交互式回答，按键按 `options[]` 生成（常见 `[a]llow / [s]ession / [d]eny`），`question` 类逐题提问（空行跳过整个提问；`optional` 的题——MCP elicitation 表单里非必填的属性——空行只是留空这一题、接着问下一题，答复里没有它）；`--auto-approve` 自动答复（危险，**启动时**就在 stderr 警告，不是等到第一次自动答复）：只自动批准 `tool` / `other` 类请求的 **allow_once** 选项（带 `detail.url`、要用户去浏览器里打开链接再确认的 `other` 请求除外：自动答复等于替用户声称已经完成了），没有 allow_once 就拒绝，绝不升级成 allow_always；`mode_change` / `plan` / `question` 不自动答复（交互终端里照常提示，非交互时留着等 `anycon approve` 或别的设备）。`new` / `send` 同理。**来自 agent 的文本（命令、路径、URL、标题、计划、问题、选项标签、转写行）一律先「可见化」**：控制字符、ANSI 转义、双向 / 零宽字符显示成转义序列，不能改写终端上已显示的内容；默认展示全文，超过 2000 字符才截断并注明 `…(+N chars; press v to view all)`，按 `v` 打印全文而不作答——被提示注入的 agent 不能把危险部分藏在截断之后或用 `\r` 盖掉 |
| `anycon cancel <session>` | 中断当前 turn |
| `anycon approve <request-id> [--session]` · `anycon deny <request-id> [-m "<message>"]` | 回答一条待审批请求，`anycon pending` 列出所有待审批。`approve`（不带 `--session`）选 `allow_once`；请求里没有 allow_once 选项时报错（退出码 2），不会悄悄换成 allow_always |
| `anycon history <session> [--since <seq>] [--json]` | 打印历史 |
| `anycon rename <session> <title>` · `archive [--keep-worktree \| --remove-worktree]` · `delete [--keep-worktree \| --remove-worktree] [--delete-branch]` · `unarchive` | 处置方式缺省 `auto`（ADR-34）。`--remove-worktree`（丢弃未提交的改动）和 `--delete-branch`（丢弃分支上没合并的提交）都要确认：交互终端里先问（`--yes` 跳过），非交互时必须带 `--yes`。这几个命令和 `sync`、`worktrees` 的超时是 150 秒 |
| `anycon diff <session> [--uncommitted] [--stat] [<path>...]` | `session.diff`：默认打印相对 base 的完整 unified diff（逐个文件取 patch，超过 50 个文件时只打印 `--stat` 并提示用路径过滤）；`--stat` 先打印 `session.git_status` 的一行（分支 ← base、ahead / behind、未提交、冲突）再列文件和 `+N −M`；在项目目录本身工作的会话自动用 `--uncommitted`。输出里来自仓库的文本（路径、diff 内容）照样「可见化」控制字符 |
| `anycon sync <session> [--abort]` | `session.sync_base`：打印结果（已是最新 / 合并了 N 个提交 / 冲突文件列表）；冲突时退出码 1 |
| `anycon worktrees [--project <p>]` · `anycon worktrees remove <id> [--force] [--delete-branch] [--yes]` | `workspace.worktrees` / `workspace.remove_worktree`：表格列 ID、PROJECT、BRANCH、SESSION、STATE、UNCOMMITTED、AHEAD、SIZE。`--force`（丢弃未提交的改动）和 `--delete-branch` 都要确认，规则同 `delete` |
| `anycon search "<query>" [--project]` | daemon 本地 FTS |
| `anycon promote <session> <project-name>` | scratch 转项目 |

**`auto` 模式用不了时的说明**（[daemon.md § 29.14](daemon.md#2914-auto-模式)）：`new`、`send`、`attach` 跟着的会话收到 `error`、`code = invalid_settings` 时，事件不带是哪一项设置，CLI 按会话自己的情况判断（和 Web 一样，[web.md § 16.4](web.md#164-会话页和通知)）：读一次这个会话的摘要和 `agent.list`，agent 是镜像 agent（id 里带 `@`）、会话的模式是 `auto`、而这个 agent 现在的模式里没有 `auto`，就在照常打印的错误后面往 stderr 多写一段：这个 agent 现在不能用 Auto 模式，原因是对 `<节点名>` 上审查器的信任被关掉了，或者那个节点不再提供审查器；要打开信任，在项目所在的节点上运行 `anycon mirror trust <节点 id>`；否则换一个权限模式。节点名取 `host.name`（清理控制字符，空的就用缩短的节点 id），命令里写完整的节点 id。三样有一样不成立、或者这两次读取有一次失败，就只有原来的错误。退出码和 `--json` 的输出不变。哪些错误要判断：实时到达的 `invalid_settings` 各判断一次；回放的历史（`attach --since`、跟上正在跑的一轮）里只看最后一条 `error`，它是 `invalid_settings` 就在回放打印完之后判断一次、写一次，更早的 `invalid_settings` 可能是别的原因，照原样打印（和 Web 只看最后一条错误是同一条规则）。

`anycon native ls --project <P> [--agent <A>]` 列出原生会话。省略 `--agent` 时查所有就绪且支持导入的 agent。命令逐页获取结果，按更新时间排序，展示原生 id、标题或预览和现有 anycon 会话 id。`--json` 在 `sessions` 中返回带 `agent` 及 `session.import_list` 条目字段的对象。省略 `--agent` 时，某个 agent 查询失败仍会输出已取得的结果，stderr 逐个报告失败的 agent，退出码为 1。`--json` 同时在 `errors` 中返回各失败的 `{ agent, code, message, reason }`，无细分原因时 `reason` 为 `null`。

`anycon native import <AGENT_SESSION_ID> --project <P> --agent <A> [--copy]` 导入同一项目目录里发现的原生会话，打印新会话 id，`--json` 输出会话摘要。默认接管，下一条消息续接同一个 agent 会话。终端还开着并同时使用时，两边可能同时写入，daemon 无法检测这一情况。此时用 `--copy`，第一次发送时分叉一份独立对话，需要 agent 支持分叉。原生旧对话继续由 agent 管理。ZIP 的导入命令是 `anycon import <ZIP>`。

`anycon rewind <SESSION> (--to <MESSAGE_ID> | --last) [--scope conversation|files|both] [-y]`。缺省回退对话。`--last` 取最近一个未回退且开启了一轮的用户消息。检查目标和范围后向用户确认，非交互和 `--json` 用 `-y`。JSON 成功时输出 `SessionRewindResult`。文件恢复覆盖 agent 编辑工具的改动，包括获准在工作目录之外进行的编辑，保留 shell 命令、Git 提交和已经推到远端的内容；失败时工作目录可能只恢复一部分，可用 Git 查看与处理 worktree。部分恢复的 JSON 错误包含 `partial: true`。文件已完整恢复而对话回退失败时，错误包含 `rewind_result`。

### 3.6 数据与审计（本机管理）

| 命令 | 说明 |
|---|---|
| `anycon export [--out <file>] [--project <name>] [--since <date\|duration>] [--session <id>]... [--exclude-archived] [--force]` | 把会话历史（含附件，已归档的也在）导出成一个 zip，用于备份和搬迁。细节见下面「导出与导入」 |
| `anycon import <file> [--dry-run]` | 导入 `anycon export` 产生的 zip：严格校验，已经存在的会话跳过、不覆盖。细节见下面 |
| `anycon audit [--since] [--device] [--json]` | 本地审计日志 |
| `anycon config get <key>` · `set <key> <value>` · `edit` · `path` | 读写 `config.toml`；`set` 后对支持热加载的键立即生效，否则提示重启。`set workspace.link_roots` 之后打印 daemon 对每一项的判定；`set workspace.root` / `workspace.extra_roots` 之后按 daemon 启动时的规则判一遍，配置错误（daemon 会拒绝启动）和暂时用不了的额外根（会被跳过）各打印一行警告（`--json` 在 `workspace_roots_warnings` 里）。只作用于本机，不提供远程版本：远程改配置是 Web / SDK 的 `node.set_config`，只有一张白名单，放宽类的改动要节点口令（[ADR-43](../decisions.md#adr-43-远程修改节点配置白名单安全相关的只能收紧)、[ADR-75](../decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）；本机的 `config set` 不受白名单限制，是改白名单之外的键（agent 的 `command` / `env`、`hub.*`、`workspace.root` 等）的办法。`set` 和 `edit` 在 anycon 拉起的 agent 里（环境里有 `ANYCON_AGENT`）拒绝（退出码 5，`forbidden`），`get` 和 `path` 照常；这是护栏，不是安全边界 |
| `anycon logs [-f] [-n 200]` | daemon 日志（本机读日志文件，不过滤；远程客户端用 `node.logs`，会去掉可能带会话文字的行，[daemon.md § 17](daemon.md#17-诊断)） |
| `anycon stats` | 运行时长、会话数、磁盘占用、hub 连接状态 |

**导出与导入**（`export` / `import`，文件格式和校验规则在 [daemon.md § 20](daemon.md#20-导出文件格式anycon-export--import)）：

- **通道**：本机管理命令，走本机 socket 的 `local.export` / `local.import`，由 daemon 读写数据库（它拥有数据库，不会和正在跑的会话并发写）。不经 hub，远程节点不支持（给了 `--node` → 退出码 2）；经 hub 调用这两个方法一律 `forbidden`。daemon 没在运行时退出码 3，说明要先 `anycon service start`（或 `anycon daemon`）：导出导入都要 daemon 在，因为数据库归它管。路径都在 CLI 这一侧变成绝对路径再发给 daemon。
- **进度**：长请求，没有超时。`local.progress` 通知只发给发起的这个连接；交互终端的 stderr 画一行 `exporting sessions 12/340 (84.2 MiB)`，管道和 `--json` 时不画。Ctrl+C 断开连接，daemon 随之取消（导出删掉临时文件，导入回滚正在写的那个会话；已经导入完的会话留着），退出码 130。
- **`export`**：
  - 缺省输出到当前目录的 `anycon-export-<节点名>-<日期>.zip`（节点名里非字母数字 / `._-` 的字符换成 `-`，日期是 UTC 的 `YYYY-MM-DD`）；`--out` 给的是已有目录就把默认文件名放进去。先写同目录的临时文件（权限 0600；Windows 上是只有当前用户、SYSTEM 和 Administrators 能访问的 DACL），写完 fsync 再 rename，失败或取消时不留任何文件。输出文件已经存在时退出码 1（`exists`），加 `--force` 才覆盖。
  - 选哪些会话：`--project <name>`（项目名的比较规则同 `ls`）、`--since`（按会话**最后活动时间**，取会话行的更新时间和最后一个事件的时间中较大的；写法是时长 `7d` / `12h`、UTC 日期 `2026-10-01`（当天 00:00）、UTC 时刻 `2026-10-01T12:30:00Z`、Unix 毫秒）、`--session <id>`（可重复，id 前缀和 `last` 都行，在 CLI 里解析成完整 id；点名的会话不受下面 `--exclude-archived` 的限制，找不到 → 退出码 1）。几个条件取交集。
  - **已归档的会话**：默认**包含**。导出是用户唯一的备份 / 搬迁手段，不带参数的 `anycon export` 就该是完整备份，不能悄悄少。`--exclude-archived` 才把已归档的排除（这和 `ls` 相反：`ls` 是看列表，默认只看没归档的）；排除了几个记在 `--json` 结果的 `skipped_archived` 里（不排除时恒为 0），不再另外在 stderr 提示。点名的 `--session` 不受 `--exclude-archived` 限制。
  - 筛选条件选出 0 个会话也写出一个合法的空压缩包，退出码 0（定时备份不该因为「今天没有新会话」失败）。
  - 完成后打印 `exported 12 sessions (340 events, 5 attachments, 84.2 MiB) to <path>`；附件文件丢了或和记录对不上（磁盘损坏）、会话在导出过程中被删了，stderr 打 `warning: …`，其余照常导出；`--json` 时 stdout 是一个 `{ path, bytes, sessions, events, blobs, skipped_archived, warnings }` 对象。
- **`import`**：
  - 严格校验、只认格式里定义的路径、不覆盖已有会话、每个会话一个事务，规则见 daemon.md § 20.4。`--dry-run` 做完全部校验（含逐个附件的 SHA-256 和逐行事件）但什么都不写，报告「会导入多少」。
  - 报告：`imported 3 sessions (212 events, 4 attachments), skipped 1, failed 0`，下面逐个列出跳过的会话（`already exists, left as it is`）和失败的会话（原因）、来源（节点名、导出时间、anycon 版本）；压缩包里的会话属于本机不存在的项目时，stderr 打一条 warning（会话照样导入、能看，要继续就建一个同名项目或关联目录）；`sessions.history_retention` 设了且导入的会话比它老时也打 warning（下一次清理会删掉它们）。`--json` 时 stdout 是 `{ dry_run, total, imported, skipped, failed, events, blobs, source_node, source_version, exported_at_ms, warnings }`。
  - 退出码：整个压缩包被拒绝（不是 zip、manifest 的 `format` / `version` 不认识、条目名不在格式里、符号链接、超过大小上限……）→ 2，什么都没写；有会话失败（内容校验不过）→ 1，报告照常打印，别的会话已经导入；文件不存在 → 2；全部成功或跳过 → 0。
  - 导入的会话**没有 agent 进程**，也不带原来的 agent 会话 id：之后发消息开一个新的 agent 会话（历史仍在、仍可搜索，但 agent 不记得之前的对话），原因见 daemon.md § 20.5。有 worktree 的会话，worktree 目录不在本机，下一条消息按分支重建（重建不了会报错，历史照样能看）。
- **隐私**：压缩包里是会话的**明文**内容（消息、工具输出、附件）和会话设置（含会话 `env` 的值），权限 0600，和数据目录一样要妥善保管；不含节点密钥、配对设备、配置和审计日志。hub 不参与。审计记 `export` / `import`，只记数量和压缩包的文件名（不含目录），不记内容。

### 3.7 `anycon mcp`

`anycon mcp [--allow-dangerous-modes] [--allow-nested]`：stdio 上的 [MCP](https://modelcontextprotocol.io) server，让别的 agent 通过 MCP 工具查看和驱动这个节点上的会话。设计和边界见 [ADR-49](../decisions.md#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)。

- **传输**：换行分隔的 JSON-RPC 2.0，一行一条消息；stdout 只写协议消息，日志和提示走 stderr；stdin EOF 即退出（还在跑的调用最多再等 10 秒）。只实现 tools（`initialize`、`ping`、`tools/list`、`tools/call` 和通知）；协议版本 `2025-06-18`、`2025-03-26`、`2024-11-05`，客户端请求的版本在列表里就回它，否则回 `2025-06-18`。没有 resources / prompts / sampling，不收 JSON-RPC 批量。手写实现，没有 MCP SDK 依赖。
- **连接**：用 CLI 的连接层，全局选项 `--hub` / `--node` / `--local` / `--timeout` 的含义和其它客户端命令一样（默认连本机 daemon 的 socket）。daemon 没在跑不会让 server 退出：`initialize` 和 `tools/list` 照常，工具调用返回错误，daemon 起来之后下一次调用就能用。连上本机 daemon 后先发 `local.set_client { client: "mcp" }`，审计里这条连接的操作记为 `local-mcp`（人敲的命令是 `local-cli`）；经 hub 连远程节点时不发，审计里是配对的设备。
- **标志**：
  - `--allow-dangerous-modes`：`create_session` 可以选节点标为 `dangerous` 的权限模式，`send_message` 可以向已经处在这类模式的会话发消息。缺省两者都拒绝：包括 `create_session` 没指定 `mode` 而 agent 的默认模式是危险的，以及模式不在节点的 `agent.list` 里、风险判断不了的（未知就不放行）；`cancel_turn` 和只读工具不受这个限制。节点自己的 `permissions.allow_dangerous_modes` 仍是上限，两道都要过
  - `--allow-nested`：在 anycon 拉起的 agent 里启动（环境里有 `ANYCON_AGENT`）时，缺省 `create_session`、`send_message`、`cancel_turn` 返回错误，只读工具照常；带这个标志放开。`add_todo` 不在其内：它不开会话、不触发 turn，只往清单里记一项，在 anycon 拉起的 agent 里也能用，不需要这个标志（见下表和 [§ 3.8](#38-anycon-todo)）。这是防误用的护栏，不是安全边界（[daemon.md § 5.5](daemon.md#55-子进程环境)）
- **工具**（名字 snake_case，参数用 JSON Schema 声明，多传的参数被拒绝；结果是一个文字块，内容是紧凑 JSON，`get_diff` 带 `path` 时多一个补丁文字块；失败时 `isError: true`）：

| 工具 | 映射到 | 说明 |
|---|---|---|
| `list_agents` | `agent.list` | 每个 agent 的状态、模型（含思考等级）、权限模式及其 `risk`；模式带 `selectable`（本次启动能不能选） |
| `list_projects` | `workspace.list` | 项目名、路径、git 分支和是否有改动、活动会话数 |
| `list_sessions` | `session.list` | 可按 `project`、`status`（`running` / `waiting` / `idle` / `ended` / `error` / `queued`）过滤，`include_archived`，`limit`（缺省 20，上限 100） |
| `read_session` | `session.get` + `session.history` | 会话状态加最近 `limit` 条（缺省 20，上限 100）用户 / 助手消息的文字，每条 ≤ 4 000 字符、总共约 60 000 字符；不含工具输出。`next_before_seq` 传给 `before_seq` 往前翻。等待审批的会话带 `waiting_permission`（请求的标题和种类） |
| `search_sessions` | `session.search` | 全文搜索（`query`、可选 `project`、`limit` 缺省 20 上限 50）；命中词用 `**` 包住 |
| `create_session` | `agent.list` + `session.create` | `prompt`（必填）、`project`（省略 = scratch）、`agent`（只有一个 ready 时可省）、`model`、`thinking`、`mode`、`worktree`（省略 = 按节点的 `worktree.default`，项目开不了就退回项目目录，同 `anycon new`），再加 `wait` / `timeout_seconds`。**没有** `env` 和别的会话设置。拒绝危险模式和风险未知的模式（见标志）。环境里有非空的 `ANYCON_SESSION_ID` 时带上 `origin_session`，同 `anycon new` |
| `send_message` | `session.send` | `session`（id、前缀或 `last`）、`message`、`wait`（缺省 true）、`timeout_seconds`（缺省 50，范围 1–600）。会话处在危险模式时拒绝（见标志） |
| `cancel_turn` | `session.cancel` | 中断当前 turn |
| `get_diff` | `session.diff` | `session`、可选 `uncommitted`、`path`；不带 `path` 列文件和行数（≤ 200 个），带 `path` 给补丁（≤ 10 万字符）。在项目目录本身工作的会话只有未提交的改动 |
| `list_todos` | `todo.list` | 只读。可选 `project`、`include_closed`（缺省不含 `done` / `dropped`）、`limit`（缺省 50，上限 200）、`before`（`{ updated_ms, id }`，取上一页最后一项的这两个值，翻下一页）；每项带 id、标题、正文（≤ 2 000 字符）、项目、状态、截止时间、来源（`source.kind`）和 `unreviewed`；有没给出的项时 `has_more` 为 true（这个版本不认识的来源输出成 `unknown`） |
| `add_todo` | `todo.add` | `title`（必填，单行 ≤ 200 字符）、`body`、`project`。**总是带 `agent: true`**，连的是本机 socket 还是经 hub 都一样；环境里有 `ANYCON_SESSION_ID`（在 anycon 拉起的 agent 里）时带上 `origin_session`。写进去的项标着 agent 加的、`unreviewed`，节点上这类项最多 100 个（满了得到明确的错误）。**在 anycon 拉起的 agent 里不需要 `--allow-nested`**。**没有**修改、关闭、删除清单项的工具，也不能指定截止时间 |

  `wait` 为 true（`create_session` 和 `send_message` 缺省）时，调用等到**这条消息触发的那一轮**结束（会话忙时消息先排队，等的是排在它后面的那个 turn，不是正在跑的这一个；插话进了正在跑的 turn 就等这个 turn），返回 `outcome`：`completed`（`text` 是这一轮助手的文字，工具调用前后的几段之间留一个空行，上限 30 000 字符、超出保留末尾；`usage` 有这一轮和会话累计的用量；`session_status`）、`cancelled`、`failed`（带 `error`）、**`waiting_permission`**（带请求的 `kind` 和 `title`，立即返回，不等超时）、**`still_running`**（超时：`note` 按实际情况说是 turn 还在跑、排在别的 turn 后面，还是因 `sessions.max_concurrent` 在排队；之后用 `read_session` 查）、**`delivery_uncertain`**（这条消息有送达不确定标记。有关联 turn 时，返回可用的 `turn_end_reason` 和 `error`，包括 agent 给出的 `resets_at_ms` 和 `limit_scope`。重发前可检查会话）、**`dropped`**（兼容旧 daemon：队列已清空且没有该消息的送达标记）。`wait: false` 时返回消息已被接受（`send_message`：`sent`、`queued`；`create_session`：新会话的摘要）。**没有任何批准或拒绝权限请求的工具**：`waiting_permission` 要由人在已配对设备上、或用 `anycon approve` / `anycon deny` 处理。
- **在 MCP 客户端里配置**：server 命令是 `anycon`，参数是 `mcp`。通用写法（各客户端的配置文件格式不同，字段名大同小异）：

  ```json
  { "mcpServers": { "anycon": { "command": "anycon", "args": ["mcp"] } } }
  ```

  连别的节点、放开危险模式等都写在 `args` 里：`["mcp", "--node", "mac-mini"]`、`["mcp", "--allow-dangerous-modes"]`。多数 MCP 客户端有自己的工具调用超时（常见 60 秒），长任务把 `timeout_seconds` 留在缺省，超时返回 `still_running` 后用 `read_session` 查，或者调大客户端的超时。`anycon` 要在客户端启动 server 时的 `PATH` 上，否则写绝对路径；`ANYCON_HOME` 非缺省时用 `env` 传。

### 3.8 `anycon todo`

节点上的个人清单（[daemon.md § 21](daemon.md#21-清单)，[ADR-54](../decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)）。客户端命令：走 `--hub` / `--node` / `--local` 选出的连接，和 `anycon ls` 一样；节点是旧 daemon（没有 `capabilities.todo`）时得到 `unsupported`。

| 命令 | 说明 |
|---|---|
| `anycon todo add <title> [--body <text>] [--project <name>] [--due <time>] [--repeat <spec> [--auto-close] [--keep-state [--no-state-hint]]] [--twin]` | `todo.add`，id 由 CLI 生成（UUID）。打印 `added <id 前 8 位>  <title>`；`--json` 打印这一项。`--body` 是 Markdown（≤ 16 KiB），`--project` 不校验项目是否存在。**`--due`**：`YYYY-MM-DD`（当天 00:00 UTC），或 RFC 3339 时刻（`2026-12-01T09:00:00Z`、`2026-12-01T17:00+08:00`；秒可省，不收小数秒）；别的写法 → 退出码 2。标题为空 / 超过 200 字符 / 含换行、清单已满（1 000 个没关闭的项）也是错误（退出码 2，说明原因）。**`--repeat <spec>`**：让这一项成为周期项（模板，[daemon.md § 26.9](daemon.md#269-周期项和-pr-事件4b)），`<spec>` 写成 `daily@09:00`、`weekdays@09:00`、`weekly:mon@09:00`（时间是节点本地时钟的 `HH:MM`；星期写 `mon` `tue` `wed` `thu` `fri` `sat` `sun`，不分大小写）；另有一天里重复多次的写法 `<days>@<from>-<until>/<every>`：`<days>` 是 `daily`、`weekdays` 或 `weekly:<mon..sun>`，`<every>` 是 `<n>m` 或 `<n>h`（15m 到 12h），如 `weekdays@09:00-18:00/2h`、`weekly:mon@09:00-12:00/30m`；`<until>` 要晚于 `<from>`。写错 → 退出码 2，提示全部写法。**`--auto-close`**（只能和 `--repeat` 一起用）：模板的 `repeat.auto_close`，Twin 判断这个模板复制出来的项做完了就直接关闭、不进待验收，并归档它派出的本机会话（[daemon.md § 26.9](daemon.md#269-周期项和-pr-事件4b)）。**`--keep-state`**（只能和 `--repeat` 一起用）：模板的 `repeat.keep_state`，打开跨次状态（[daemon.md § 26.11](daemon.md#2611-周期项的跨次状态)）；**`--no-state-hint`**（只能和 `--keep-state` 一起用）：`repeat.state_hint_off`，第一条消息里不放用法说明。间隔写法和 `--auto-close` 需要节点有 `capabilities.todo_repeat_interval`，`--keep-state` 需要 `capabilities.todo_repeat_state`，旧 daemon 上 CLI 直接说「daemon 太旧」。agent 环境里拒绝执行（退出码 5） |
| `anycon todo edit <id> --repeat <spec>` · `--no-repeat` · `--auto-close` · `--no-auto-close` · `--keep-state` · `--no-keep-state` · `--state-hint` · `--no-state-hint` | `todo.update { repeat }` 设置或替换周期规则，`--no-repeat` 用 `clear: ["repeat"]` 清掉它（这一项变回普通的项）；`--repeat` 和 `--no-repeat` 不能同时给，`--no-repeat` 也不能和别的开关一起给，每对开关（`--auto-close` / `--no-auto-close`、`--keep-state` / `--no-keep-state`、`--state-hint` / `--no-state-hint`）的两边不能同时给，至少给一个选项（退出码 2）。开关可以单独给：CLI 先 `todo.get` 读出这一项，不是周期项就报错（退出码 2），否则把它现在的规则原样发回、只改给了的开关；和 `--repeat` 一起给时用新规则加上这些设置；没给的开关沿用这一项现在的值（只给 `--repeat` 时 `auto_close`、`keep_state`、`state_hint_off` 都沿用）。`--no-state-hint` 要求结果里 `keep_state` 开着，否则退出码 2；关掉 `keep_state` 时 `state_hint_off` 一起清掉，已存的条目不删（`anycon todo state clear` 清）。结果开着 `keep_state` 时需要 `capabilities.todo_repeat_state`。打印 `<id 前 8 位> repeats <规则> next <UTC 时间>` 或 `<id 前 8 位> no longer repeats`；`--json` 打印这一项。规则和 `add --repeat` 一样；模板可以 `assign … twin` / `add --twin`（每一次复制出来的都交给 Twin），但不能派发（`run`），收到 `invalid` / `repeat_template` 时 CLI 说明「周期项是模板，派发它复制出来的那一项」。agent 环境里拒绝执行（退出码 5） |
| `anycon todo repeat-now <id>` | `todo.repeat_now`：现在复制出一项周期项的副本，不动它的下一次时间。打印 `added <新项 id 前 8 位>  <title>`（和 `add` 一样）；`--json` 打印新的一项。`invalid` 的原因都翻成人话：不是周期项、已关闭（提示 `reopen`）、还没收下、清单已满，以及上一份还没关闭（带那一份 id 的前 8 位）；都是退出码 2。节点没有 `capabilities.todo_repeat_interval` 时说「daemon 太旧」（退出码 1）。agent 环境里拒绝执行（退出码 5） |
| `anycon todo assign <id> me\|twin` | `todo.update { handler }`，改变处理人，不改 `state`。agent 环境里拒绝执行（退出码 5） |
| `anycon todo ls [--all] [--project <name>] [--json]` | `todo.list`，**一页页翻到 `has_more = false`**，按 `id` 去重。缺省只列没关闭的，`--all` 加上 `done` / `dropped`；按最近修改从新到旧。列：ID（前 8 位）、STATE、ACTIVITY（派发过的项，会话现在的情况：`working` / `waiting` / `review`，算出来的，§ 22.3）、DUE（UTC）、REPEAT（周期项的规则和节点算出的下一次时间，写成 `weekly:fri@18:30 next 2026-12-04 10:30Z`，间隔规则写成 `weekdays@09:00-18:00/2h`，开着自动关闭的在规则后加 `auto-close`，开着跨次状态的加 `keeps-state`（关了用法说明的写 `keeps-state(no-note)`），下一次换成 UTC 显示、规则的时间是节点的本地时钟；不是周期项的为空）、PROJECT、BY（agent 加的项写 `agent`，没被收下的写 `agent (unreviewed)`；这个版本不认识的来源写 `other`，没被收下的写 `other (unreviewed)`；周期项复制出来的写 `repeat`）、TITLE；没有项时打印 `no to-dos`。`--json` 是 `{ "todos": [Todo] }`（CLI 解析之后再输出，不是 daemon 的原始 JSON：这个版本不认识的 `source.kind` 输出成 `"unknown"`） |
| `anycon todo done <id>` · `drop <id>` · `reopen <id>` | `todo.update { state }`：`done`、`dropped`、`open`。打印新状态和标题；`--json` 打印这一项 |
| `anycon todo rm <id>` | `todo.delete`（物理删除） |
| `anycon todo run <id> [--agent <id>] [--model <id>] [--mode <id>] [--project <name>] [--local] [--allow-push] [--dry-run]` | `todo.dispatch`（[daemon.md § 22](daemon.md#22-派发)）：把这一项交给 agent。`--dry-run` 用 `todo.dispatch_preview` 打印此刻会发出的第一条消息（含带过去的之前的结果）、什么都不发（不选 agent，不开会话；终端转义和控制字符显示成转义形式，`--json` 是 `{ "first_message" }` 原文）。`--agent` 缺省是唯一 ready 的 agent（和 `anycon new` 一样）；`--project` 缺省用这一项的，不同时这一项被改成它；缺省在新的 worktree 里（项目能开的话，不看 `worktree.default`），`--local` 明确在项目目录里（没有隔离，输出里写明）；缺省带「不 push、不开 PR」，所选 agent 没有这个选项时被拒绝（`unsupported`，退出码 1，提示加 `--allow-push`），`--allow-push` 放弃它。第一条消息由 daemon 生成，没有 `--prompt`；每次运行带一个新的 `message_id`（重发时 daemon 返回第一次的结果，不开第二个会话）。打印 `dispatched <id 前 8 位>  <title>`、会话 id 和工作位置（worktree 的分支，或「项目目录」）、有没有「不 push」，以及怎么接着看；`--json` 打印 `{ todo, session }`。已关闭 → 退出码 2（提示先 `reopen`），已派发 20 次、没有项目 → 退出码 2，项目不存在 → 1 |
| `anycon todo state <sub> --todo <id> …` | 周期项的跨次状态（[daemon.md § 26.11](daemon.md#2611-周期项的跨次状态)），见下面「`anycon todo state`」 |
| `anycon todo history <id> [--json]` | `todo.history`，一页页翻到 `has_more = false`，**从新到旧**：`#<seq>  <UTC 时间>  <发生了什么>`，`result` 的文字（agent 写的，经 `visible` 把控制字符显示成转义）缩进列在下面；状态变化只有人改的（会话引起的变化是 `activity`，不在历史里）；没有事件时打印 `nothing has happened on this item yet`。`--json` 是 `{ "events": [TodoEvent] }`（同样从新到旧） |

**`anycon todo state`**：开着 `repeat.keep_state` 的周期项（模板）的「键 → 值」表。`--todo <id>` 是模板或它复制出来的某一项（接受唯一前缀，规则见下），两者读写的是模板的同一份；派出的会话里的 agent 用的是第一条消息里写的模板 id。节点没有 `capabilities.todo_repeat_state`（或 daemon 回 method not found）时说「daemon 太旧」（退出码 1）。

| 命令 | 说明 |
|---|---|
| `anycon todo state unseen --todo <id>` | stdin 一行一个键（去掉行尾的 `\r`，跳过空行），`todo.state_unseen` 每批 2000 个，按给的顺序、跨批去重，打印没存着的键，一行一个（daemon 校验过键不含控制字符和换行，原样输出，方便接管道）；`--json` 是 `{ template_id, unseen }`。stdin 为空时也检查一次这一项能不能用状态 |
| `anycon todo state set --todo <id> <key> [value]` | `todo.state_set`，`value` 缺省空串。打印 `stored; <N> entries`，有淘汰时注明淘汰了几条；`--json` 是结果 |
| `anycon todo state get --todo <id> <key>` | `todo.state_get`，打印值（经 `visible` 把控制字符显示成转义）；没存着这个键 → 退出码 1（`--json` 时打印结果、同样退出码 1） |
| `anycon todo state ls --todo <id> [--prefix <p>]` | `todo.state_list`，一页页翻完。列：KEY、WRITTEN（UTC）、VALUE（单行、截断）；没有条目时打印 `no entries`；`--json` 是 `{ template_id, total, entries }`（原文） |
| `anycon todo state rm --todo <id> <key>` | `todo.state_delete`。打印 `removed; <N> entries`，没存着这个键时打印 `nothing removed`（退出码 0） |
| `anycon todo state clear --todo <id>` | `todo.state_clear`，删掉全部条目，开关关着时也能用。agent 环境里拒绝执行（退出码 5） |

daemon 的拒绝原因翻成人话：不是周期项（`not_repeating`）、模板已删（`template_gone`）、没开跨次状态（`state_off`，提示 `anycon todo edit <id> --keep-state`）、会话不是从这个模板派出的（`origin_session`）；退出码同 `invalid`（2）/ `forbidden`（5）。键和值可能是 agent 写的：表格和 `get` 的输出把终端转义显示成转义形式，`--json` 给原文。

`<id>` 接受唯一前缀（UUID 的前几位，不区分大小写；id 本身是小写 UUID），和会话 id 一样：完整的 UUID 直接用，不列清单；前缀先在没关闭的项里找，找不到再翻已关闭的（`reopen` 反过来：先在已关闭的项里找，只有它们里没有匹配才看没关闭的，所以已经是 open 的项仍得到 `nothing changed`；一个前缀同时匹配一个没关闭的和一个已关闭的项时，`reopen` 用已关闭的，`done` / `drop` 用没关闭的，不算歧义）；没有匹配 → 退出码 1（`not_found`），匹配到多个 → 2，提示用更长的前缀。`done` / `drop` / `reopen` 用前缀时，遇到已经是目标状态的项，打印 `nothing changed: … is already …`，不说改了；用完整 UUID 时没列过清单、不知道原来的状态，只打印现在的状态（`<id> is done`）。

**在 anycon 拉起的 agent 里**（环境里有 `ANYCON_AGENT` 且不是空串或 `0`，和 `anycon mcp` 是同一个判断）：

- `add` 带 `agent: true`，并把环境里的 `ANYCON_SESSION_ID` 作为 `origin_session`（会话存在才会被记下，[daemon.md § 21.2](daemon.md#212-todo)）。会话里的 agent 不需要配置 MCP 就能跑 `anycon` 命令，这是它记「之后要处理」最顺手的写法
- `ls`、`history` 照常
- `todo state` 除 `clear` 以外照常，请求带 `agent: true` 和 `origin_session`；`clear` 拒绝执行（退出码 5）。见下
- `run` 是替在这个会话里发消息的人做的（[daemon.md § 22.9](daemon.md#229-会话里的-agent-替用户派发开始运行)）：请求带 `origin_session`（环境里的 `ANYCON_SESSION_ID`），节点只在这个会话当前这一轮是人发消息开的、还在进行时接受，记成那个人经这个会话做的；不能选危险模式（`--mode`，或 agent 的缺省模式），不会把没收下的项收下。`--dry-run` 不派发，照常。拒绝都是退出码 5，stderr 写明原因，并让 agent 把情况告诉用户：环境里没有 `ANYCON_SESSION_ID`（ACP agent）、节点没有公布 `capabilities.dispatch_from_session`（这两种不发请求）；节点回 `forbidden` 时按 `data.reason` 说明（`not_found`：节点上没有这个会话；`unattended`：这个会话是流程运行或 Twin 开的；`turn`：这一轮不是人发消息开的）。`history` 把这样的派发写成 `by the agent in session <会话 id> for <人>`
- `done` / `drop` / `reopen` / `rm` / `repeat-now` / `assign` / `edit` / `add --twin` / `add --repeat` 拒绝执行：退出码 5，stderr 说明这些在 anycon 拉起的 agent 里不可用、由人来做（`repeat-now` 的说明是「执行周期项会给你和 Twin 增加工作」，别的是「关闭、重新打开、删除由你来做」）。这是 **CLI 自己**做的拒绝（daemon 看不到环境变量，只拦自报了 `mcp` 的连接）。和 `anycon mcp` 不给 agent 修改清单的工具是同一条界线

这是**护栏，不是安全边界**：`ANYCON_AGENT` 是 agent 能改的环境变量，能执行 shell 的 agent 本来也能直接发 RPC。它防的是 agent 照常干活时顺手改掉人的清单，对存心隐藏来源的本机进程没有约束力；daemon 把「带了 `agent: true`」的项、以及来自自报了 `local.set_client { client: "mcp" }` 的本机连接的项标成 agent 加的（后者同样是连接自报的）。

### 3.9 `anycon rule`

节点上的决策档案（[daemon.md § 23](daemon.md#23-决策档案)，[ADR-54](../decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)）：你自己的做法，生效的规则写进派发出去的会话的系统提示。客户端命令：走 `--hub` / `--node` / `--local` 选出的连接，和 `anycon todo` 一样；节点是旧 daemon（没有 `capabilities.rules`）时得到 `unsupported`。

| 命令 | 说明 |
|---|---|
| `anycon rule add <text> [--project <name>] [--group]` | `rule.add`，id 由 CLI 生成（UUID）。`<text>` 一两句话，最多 600 个字符，可以含换行；`--project` 只让规则进这个项目的会话（不校验项目是否存在），缺省是节点上所有项目。人敲的命令直接生效：打印 `added <id 前 8 位>  <规则>`；`--json` 打印这条规则。超出注入的字数上限（一个会话最多 4096 字节的规则）→ 退出码 2，提示先合并或停用几条；不含 `rejected` 的总数已满 300 → 退出码 2；agent 提的待确认规则已满 50（在 agent 里运行时）→ 退出码 2；文字里有双向控制符或零宽字符 → 退出码 2 |
| `anycon rule ls [--all] [--json]` | `rule.list`。缺省列 `active` 和 `pending`，`--all` 加上 `disabled` 和 `rejected`；按创建时间从早到晚。列：ID（前 8 位）、STATUS（过期的规则写 `STALE`：状态仍是 active，但不再交给 agent）、SYNC（node / group）、PROJECT、BY（agent 提的写 `agent`，待确认的写 `agent (needs review)`）、RULE（多行的用 ` / ` 连成一行，最多 100 个字符，控制字符去掉）；最后一行写一个会话最多拿到多少字节的规则（全节点的加上最大的项目的）。`--json` 是 `{ "rules": [Rule], "budget": RuleBudget }` |
| `anycon rule show <id>` | 一条规则的全部内容：文字（`visible()`，控制字符显示成转义，换行保留）、状态、同步范围、项目、来源（人写的 / 回答里记的 / 提炼的 / agent 提的，agent 提的带来源会话）。`ls` 把规则截成一行，确认之前用它看全文；只读，在 anycon 拉起的 agent 里也能用。`--json` 是这条规则 |
| `anycon rule confirm <id>` · `enable <id>` | `rule.update { status: active }`。`confirm` 用在待确认的规则上，`enable` 用在停用的上，效果一样。打印 `confirmed …` / `enabled …`，**后面是被激活的这条规则的全文、项目和来源**（生效的规则原样进每个会话的系统提示）；`--json` 打印这条规则 |
| `anycon rule reject <id>` | `rule.update { status: rejected }`：留着，之后提炼时不再提同样的，但永远不生效 |
| `anycon rule disable <id>` | `rule.update { status: disabled }`：停用，留着，可以再 `enable` |
| `anycon rule restore <id>` | `rule.update { stale: false }`（[daemon.md § 26.10](daemon.md#2610-规则的过期和以后都这样4c)）：恢复一条**过期**的规则（生效的规则 60 天没被注入也没被引用，daemon 标上，不再交给 agent、不占字数预算）。和 `enable` 一样过字数检查（放不下 → 退出码 2，提示先合并或停用几条）。打印 `restored …`，后面是这条规则的全文、项目和来源；不是过期的规则打印 `nothing changed: … is not stale`。`--json` 打印这条规则 |
| `anycon rule rm <id>` | `rule.delete`（物理删除） |
| `anycon rule extract <session> [--no-wait] [--json]` | `rule.extract`（[daemon.md § 23.9](daemon.md#239-提炼)，已实现）：把这个会话的决策点交给判断后端，提炼出待确认的规则。`<session>` 接受唯一前缀，同 `anycon session`。缺省等 `rule.extract_done`（本机配置可读时最多等后端的 `timeout` 再加 30 秒；远程不公开 timeout，按允许的最大值 60 分钟再加 30 秒，两种后端相同），然后打印新建的每条规则（全文用 `visible()`，带 id 和 `anycon rule confirm <id>` 的提示）和丢掉的条数；`--no-wait` 打印开始了就退出。`--json` 等待时输出最终 `ExtractRun`，不等待时输出 `{ run, points }`，没有决策点时输出 `{ points: 0 }`。没有新的决策点时打印 `no new decision points`，退出码 0。失败时退出码 1，stderr 是错误码的说明（`budget` 带 `used / limit`）|
| `anycon rule runs [--session <session>] [--json]` | `rule.extract_runs`：最近 20 次提炼，列：时间、会话（前 8 位）、TRIGGER、STATUS、ADDED、DROPPED、错误码；第一行是今天用了几次、上限几次 |

`<id>` 接受唯一前缀（UUID 的前几位，不区分大小写），和 `anycon todo` 一样：完整的 UUID 直接用，不列表；没有匹配 → 退出码 1（`not_found`），匹配到多个 → 2。经前缀找到的规则，`confirm` / `reject` / `disable` / `enable` / `restore` / `rm` 都带它列出时的 `if_updated_ms`：这期间别处改过这条规则（比如改了文字）就不动它，提示重新 `anycon rule ls`。已经是目标状态时打印 `nothing changed: … is already …`。

`ls` / `show` 显示 `sync`（node / group）。`add --group` 发 `sync: group`，只在当前连接的一个节点上建立全节点规则；打印英文说明，其他节点由后续 Web 写入触发的同步或「对齐」补齐（只重连、读列表不会自动扩散），CLI 不执行跨节点写入。有项目且 --group 由 daemon 拒绝（not_syncable）；agent 新建始终 pending / node。

**在 anycon 拉起的 agent 里**（环境里有 `ANYCON_AGENT` 且不是空串或 `0`，和 `anycon mcp`、`anycon todo` 是同一个判断）：

- `add` 带 `agent: true`，并把环境里的 `ANYCON_SESSION_ID` 作为 `origin_session`（会话存在才记）：规则记成待确认、来源是 agent，打印 `proposed …` 并提示 `anycon rule confirm <id>`；它在你确认之前不生效
- `ls`、`show`、`runs` 照常
- `confirm` / `reject` / `disable` / `enable` / `restore` / `rm` / `extract` 拒绝执行：退出码 5，stderr 说明这些在 anycon 拉起的 agent 里不可用、由人来做。这是 **CLI 自己**做的拒绝（daemon 看不到环境变量，只拦自报了 `mcp` 的连接）

这是**护栏，不是安全边界**（理由同 § 3.8）：真正的闸是「待确认的规则要人确认才生效」。`anycon mcp` 没有规则的工具。

`anycon todo run --dry-run` 有生效的规则时，在第一条消息后面另外列出 `rules_text`（规则在会话的系统提示里，不在消息里；`--json` 里是 `rules_text` 字段）；`anycon todo history` 显示每次派发给了几条规则，或者所选 agent 收不到规则。

### 3.10 `anycon twin`

Twin 的范围、运行记录和问题（[daemon.md § 26](daemon.md#26-twin)）。所有命令走通用的 `--local` / `--hub` / `--node` 连接，支持全局 `--json`。

| 命令 | 说明 |
|---|---|
| `anycon twin status [--requester <device>]` | `twin.get`：打印状态、项目、agent / 模型 / 模式、运行名额及当天用量；本机 Twin 还有 `last wake`（上一次真实唤醒距今多久和结果）、`next wake`（UTC 时间，没有则 `-`）和 `queued`（排队等分拣的项数）三行，节点没有 `capabilities.twin_stats`（旧 daemon 不填这几项）时这三行打印 `-`，不当成「从未唤醒、没有排队」；`--json` 带 `twin.get` 的全部字段（含 `last_run`、`next_wake_ms`、`queued`、`deferred`）。`--requester` 看这个节点对一台 Twin 设备（另一个节点的 Twin，[daemon.md § 27](daemon.md#27-twin-连接)）开放了什么：`<device>` 是那台设备的 id、唯一的 id 前缀或名称（只在种类是 `twin` 的设备里找，对不上 → 退出码 2）；不给就是这个节点自己的 Twin |
| `anycon twin pause` / `resume` | `twin.set { paused }`；已派出的会话继续 |
| `anycon twin wake` | `twin.wake`；仍受 60 秒合并和最多 5 分钟的约束 |
| `anycon twin dry-run` | `twin.dry_run`：打印每一项的动作、理由、执行或跳过及原因；不执行动作，计一次判断调用 |
| `anycon twin runs [--json]` | `twin.runs`：最近的运行和每项决定；JSON 返回 `{ runs }` |
| `anycon twin questions` | `twin.questions { open_only: true }`：打印未回答的问题 id、清单项 id、问题和选项 |
| `anycon twin answer <id> <text>` | `twin.answer`，问题完整 id、回答 ≤ 2 KiB |
| `anycon twin set [--requester <device>] [--projects a,b] [--agent <id>] [--model <id>] [--mode <id>] [--max-sessions <n>] [--daily-dispatches <n>] [--clear-agent] [--clear-model] [--clear-mode]` | `twin.set`：未给的字段保持不变；`--projects ''` 清空允许项目。`--clear-*` 在合并之后清空相应选择，恢复缺省。`--requester <device>` 改的是这个节点给一台 Twin 设备的范围（同 `status --requester`；缺省什么都不开放），不动本机 Twin |
| `anycon twin link-code` | `node.twin_link_code`：打印一次性的 Twin 短码和过期时间（16 位，10 分钟，只接受 Twin 设备，再要一个会作废旧的）。`--json` 打印 `{ code, expires_ms }`。节点没连上 hub → 退出码 3；`[twin] accept_links = false` → 退出码 5（`accept_links_off`）。这个短码用来让另一个节点的 Twin 使用这个节点，在那个节点上用 `anycon twin link` 接上（下面三行） |
| `anycon twin link <code> --peer <node-id>` | `twin.link`：这个节点的 Twin 用 `<node-id>` 那个节点的 `link-code` 短码去使用它（两个节点要在同一个 hub 上）。选项叫 `--peer`，因为全局的 `--node` 选的是命令在哪个节点上跑。配对完成后核对节点 id，对不上就丢掉这次配对（B 上的设备记录要在 B 上吊销）。打印 `Linked <名称> (<id 前 8 位>)` 并提示在那个节点上用 `anycon twin set --requester <device> --projects …` 开放项目（缺省什么都不开放）；`--json` 打印 `TwinLink`。失败的原因在 stderr（`node_mismatch`、`not_found`、`timeout`、`forbidden`、`hub_changed`……）；这个节点没配置 hub 或连不上 hub → 退出码 3。要等对端完成配对，最长约一分钟（`--timeout` 不管它，用 `call_slow` 的 150 秒）。agent 环境里拒绝执行（退出码 5） |
| `anycon twin links [--json]` | `twin.links`：每条 Twin 连接一段：id 前 8 位、名称、`online` / `offline`、那个节点开放的项目（没有就写 `none opened`）、还剩的会话和每日派发次数、那个节点是否暂停了这条连接。没有就打印 `no linked nodes`；`--json` 打印 `{ links }`。agent 环境里可读 |
| `anycon twin unlink <node>` | `twin.unlink`：只在这个节点上忘掉这条连接。`<node>` 是连接的节点 id、唯一的 id 前缀或名称（对不上 → 退出码 2）。提示那个节点上的设备记录要在那边吊销（`anycon revoke`）；`--json` 打印 `{ "unlinked": <id> }`。agent 环境里拒绝执行（退出码 5） |

`anycon todo add --twin` 建立 `handler = twin` 的项；`anycon todo assign <id> me\|twin` 使用清单的唯一前缀解析。未收下的 agent 项不能交给 Twin，要先由人收下。

在 anycon 拉起的 agent 环境中，`status`、`runs`、`questions`、`links` 可读，其余子命令（含 `link-code`、`link`、`unlink`），以及 `todo add --twin`、`todo assign`，在连接之前拒绝执行，退出码 5。输出给终端的模型文字会显示控制字符，不执行终端转义；JSON 保留原始文字。

### 3.11 `anycon flow`

在一个清单项上运行流程（[daemon.md § 30](daemon.md#30-流程)）。走通用的 `--local` / `--hub` / `--node` 连接。所选节点须公布 `node.info.capabilities.flow = true`，否则报 `unsupported`（退出码 1）。流程和运行使用完整 id（保存的定义、运行用 UUID，内置定义用 `builtin:…`），清单项也接受 `anycon todo` 的唯一前缀。

| 命令 | 说明 |
|---|---|
| `anycon flow ls` | `flow.list`：先列内置模板，再列保存的流程，显示 id、名称、派发次数上界和无效的定义 |
| `anycon flow show <id>` | `flow.get`：显示定义的角色、步骤大纲（循环、逐项、分支、并行各缩进一级；分支写出每一支的条件；并行写出每一支的名字；并行的逐项写「同时 K 条」；写了 `resolve` 的加一行解决冲突用的角色和重试次数）、最坏派发次数、最多同时几个会话（大于 1 时）、最多调用判断后端几次（大于 0 时）和校验问题 |
| `anycon flow export <id>` | `flow.get`：打印一份完整的 `Flow` JSON，缺省带缩进，`--json` 时为单行 |
| `anycon flow validate <file>` | `flow.validate`：读取 `Flow` JSON 文件并显示错误、警告或计算出的上界。定义有错误时退出码为 2，`--json` 仍打印 `{ errors, warnings, bounds? }` |
| `anycon flow draft <description> [--project <name>]` | `flow.draft`：用节点的判断后端按一句话的描述起草一份定义，把 `Flow` JSON 打印到 stdout（缺省带缩进，`--json` 时为单行的 RPC 结果 `{ flow?, errors, warnings, bounds?, error? }`），校验问题写到 stderr。**不保存**：把输出存成文件、看过改过之后用 `anycon flow save`。`--project` 让起草可以用这个项目上定义的检查命令。至少等节点 16 分钟（全局的 `--timeout` 给得更长就按它；一次起草最长是判断后端时限的两倍）；等不到时节点上的调用照常做完、照常计数。节点答了但没有起草出定义（结果里没有 `flow`）退出码为 1，写明判断后端的错误码和状态码；起草出的定义有校验错误退出码为 2（JSON 照常打印）。请求被拒（没配后端、判断后端正忙、今天的次数用完）按 § 4 的 RPC 错误处理，次数用完时写出已用和上限。缺省的带缩进的输出里，控制字符（含 DEL 和 C1）和文字方向控制符写成 `\uXXXX` 转义：仍是合法的 JSON，存成文件再 `flow save` 不受影响；`flow export` 同样 |
| `anycon flow save <file>` | `flow.put`：按文件里的 `id` 新建或整份替换。缺少 `id` 时生成 UUID；另存内置模板时，从导出的 JSON 中删去 `id` 或给一个新 UUID。定义里有 `parallel`、`map.parallel` 大于 1 或 `resolve`，而节点没有公布 `capabilities.flow_parallel` 时，不发请求，报 `unsupported`（退出码 1）：旧 daemon 会忽略 `map` 的这两个字段、按串行保存（[daemon.md § 30.21](daemon.md#3021-并行)） |
| `anycon flow rm <id>` | `flow.delete`：删除保存的定义。已开始的运行继续使用开始时的快照 |
| `anycon flow run <todo> [--flow <id>] [--role <name>=<agent>[:<model>]]… [--mode <name>=<mode>]… [--allow-push <name>]… [--check <步骤 id>=<节点>[:<项目>]]… [--project <name>] [--base <ref>] [--max-dispatches <n>] [--deadline <time>]` | `flow.start`：开始运行并打印回执。缺省流程为 `builtin:plan-build-review`，项目缺省用清单项的项目。角色选项可重复，按角色合并，同一角色同一选项取最后一次。`--allow-push <name>` 给该角色传 `no_push: false`。`--check` 把一个 `check` 步骤放到别的节点上执行（见下） |
| `anycon flow runs [--todo <id>]` | `flow.runs`：按开始时间从新到旧列最近 50 次运行，可以按清单项过滤 |
| `anycon flow status <run> [--verbose]` | `flow.run_get`：显示运行的定义快照大纲和每个步骤的状态，包括重试、循环轮次和列表条目序号。显示暂停原因、正在等的 gate 和 review 草稿或节点上的等待原因，以及已派发次数和上限。有并行的块时，每一支、每一条写出状态（排队、在做、等合并、合并中、有冲突、已合并、已放弃）和 worktree 的路径，合并写一行结果（`clean` / `agent` / `human` / `dropped`）；`merge_conflict` 的暂停列出冲突的文件、要在哪个路径里解决，以及三种恢复的命令。执行记录从第一页翻到首次读取时的 `last_seq`。放在别的节点上的 `check` 写出节点名（见下） |
| `anycon flow pause <run>` / `anycon flow cancel <run>` | `flow.run_pause` / `flow.run_cancel`：暂停后已在跑的 turn 继续；取消结束这次运行 |
| `anycon flow resume <run> [--again \| --proceed] [--merge agent [--merge-role <name>] \| --merge resolved \| --merge drop] [--max-dispatches <n>] [--deadline <time> \| --no-deadline]` | `flow.run_resume`：继续调度，未给的上限保持原值。`--again` 再给暂停的循环一轮，`--proceed` 离开该循环继续。`--merge` 处理合并冲突的暂停（[daemon.md § 30.21](daemon.md#3021-并行)）：`agent` 让一个角色再解决一次（`--merge-role` 指定角色，流程没写 `resolve` 时必须给），`resolved` 表示你已经在 worktree 里解决了，`drop` 放弃这一支的改动；`--merge-role` 只能和 `--merge agent` 一起用。各暂停原因所需的参数见 [daemon.md § 30.10](daemon.md#3010-上限暂停和恢复) |
| `anycon flow approve <run> [--file <json>] [--choice <value>] [--text <answer>]` / `anycon flow stop <run>` | 用 `flow.run_get` 读正在等待的 gate 序号，再调 `flow.gate_answer`。`approve` 放行，`stop` 结束运行。review gate 可用 `--file` 提交符合列表声明的 JSON 数组（可以为空），不给文件时原样放行 `draft`。confirm gate 用不带选项的 `approve`。question gate 用 `--choice` 选一个选项（声明了选项时必须给）、`--text` 写回答（没有选项时必须给）；该给的没给、或者 `--choice` 不是其中一个选项时，把问题和各个选项打印到 stderr，以退出码 2 结束，不答复。选项用在了不对的形式上，在连接节点之后、答复之前报错 |
| `anycon flow config [--pause \| --unpause] [--daily-dispatches <n>] [--max-sessions <n>]` | 不带设置选项读 `flow.config_get`，带则调 `flow.config_set`，只写给出的字段。显示节点暂停开关、今天的派发用量和当前运行会话的用量。`--pause` 暂停新运行和新步骤，已在跑的 turn 继续 |
| `anycon flow check ls [--project <name>]` | `flow.checks`：列出节点上定义的检查命令（项目、名字、命令行、时限），可以按项目过滤 |
| `anycon flow check set <project> <name> [--time-limit <duration>] -- <command> [args…]` | `local.flow_check_set`：给一个项目定义（或整条替换）一条检查命令。`--` 之后的每个词是 argv 的一项，daemon 不经过 shell 直接执行；要用管道、`&&` 就写 `-- sh -c '…'`。`--time-limit` 是这条命令每次最多跑多久，`10s`–`2h`（写法同配置里的时长），缺省 `10m`；它不叫 `--timeout`，因为全局的 `--timeout` 是 RPC 的超时（§ 4）。**只走本机通道**：带 `--hub` / `--node` 时在连接之前报错，说明要在节点所在的机器上运行 |
| `anycon flow check rm <project> <name>` | `local.flow_check_delete`：删除一条检查命令。同样只走本机通道 |

`--role` 里的 agent 可以是镜像 agent（[daemon.md § 30.16](daemon.md#3016-镜像-agent-担任角色)）：写 `<agent>@<节点>`，节点可以是完整的 id、完全相等的名字或者唯一的 id 前缀，解析同 `anycon new --agent`；对不上或者不唯一就报错并列出候选。节点名里可以有 `:`，所以 `<agent>@<节点>[:<模型>]` 可能有不止一种切法：只有一种对得上就用它，有两种都对得上就报错并列出来，让人改用完整的节点 id。`anycon flow status` 对 `agent_unavailable` 的暂停写明是在等别的节点上的 agent、还是被那个节点拒绝了，有自动再试的时间就写上。暂停是 `error`、`pause.detail = invalid_settings`，而这一步的角色是镜像 agent、角色的模式是 `auto`、这个 agent 现在的模式里没有 `auto` 时（运行当中信任被关掉，[daemon.md § 30.16](daemon.md#3016-镜像-agent-担任角色)），在照常的暂停那一行（`error at <步骤> (#<seq>) [invalid_settings]`）下面多写一句：`<节点名>` 上的 agent 现在不能用 Auto 模式（对那个节点上审查器的信任被关掉了，或者它不再提供审查器），在这台节点上运行 `anycon mirror trust <节点 id>` 打开信任，再 `anycon flow resume <run>`。节点名和 `agent_unavailable` 用同一种取法，命令里写完整的节点 id。条件有一样不成立就不加这一句。

**远程检查**（[daemon.md § 30.22](daemon.md#3022-远程检查)）：

- `flow run --check <步骤 id>=<节点>[:<项目>]` 把这个步骤放到一个镜像连接的对端上执行，可重复，同一步取最后一次。节点的写法同 `--role`（完整的 id、完全相等的名字或者唯一的 id 前缀，取自 `mirror.links`）；节点名里可以有 `:`，每个 `:` 都试一次切法，对得上的不止一种就报错。`<项目>` 缺省是运行的项目名（`--project`，没给就是清单项的项目）。节点没有公布 `capabilities.flow_remote_check` 时不发 `flow.start`，报 `unsupported`（退出码 1）：旧节点会忽略 `checks`、在本机执行。别的检查（范围、定义、在不在线）由节点做。
- `flow status` 在远程 `check` 的每条执行上写「on <节点名>」，还没开始的写「not started on <节点名>」；节点名取自 `mirror.links`，读不到时用节点 id 的前几位。`node_unavailable` 的暂停写成一句话：`offline` 是在等那个节点回来；`refused` 是被它拒绝了，有自动再试的时间就写上。远程步骤暂停在 `check` 时，在照常的暂停那一行下面多写一句要在那台机器上做什么和要运行的命令（`checks_off`、`out_of_scope`、`no_project`、`undefined`、`base_missing`、`bad_bundle`、`spawn`）。

`--deadline` 同 `todo --due` 的时间格式：`YYYY-MM-DD`（当天 00:00 UTC），或 RFC 3339 时刻（如 `2027-12-01T09:00:00Z`、`2027-12-01T17:00+08:00`，秒可省，不带小数秒）。新设置的截止时间须在未来。

所有子命令支持 `--json`，打印单行 RPC 结果。比如 `ls` 为 `{ flows }`，`run` 为 `{ run, todo }`，`runs` 为 `{ runs, has_more }`，`status` 为 `{ run, flow, execs, has_more, goal?, rework_note? }`（取完本次查看的执行记录，`has_more` 为 `false`；`goal` 是运行开始时清单项的 `{ title, body }`，节点给了才有；返工运行另有 `rework_note`（人写的要改什么）和 `run.rework`），运行控制和 gate 答复为 `FlowRun`，`rm` 为 `{}`，`check ls` 为 `{ checks }`，`check set` 为 `FlowCheck`，`check rm` 为 `{}`。RPC 错误按 § 4 写到 stderr，带节点给出的字段、原因及校验问题。

anycon 拉起的 agent 可以用 `ls`、`show`、`export`、`validate`、`runs`、`status`、`check ls` 以及不带设置选项的 `config`。`run` 是替在这个会话里发消息的人做的（[daemon.md § 22.9](daemon.md#229-会话里的-agent-替用户派发开始运行)）：请求带 `origin_session`（环境里的 `ANYCON_SESSION_ID`），节点只在这个会话当前这一轮是人发消息开的、还在进行时接受，运行的 `started_by` 是那个人、另带会话 id；环境里没有 `ANYCON_SESSION_ID` 时在连接前拒绝，节点没有公布 `capabilities.dispatch_from_session` 时不发 `flow.start`，节点回 `forbidden`（`data.field = "origin_session"`）时写明原因，都是退出码 5。其余命令（包括 `draft`、`check set`、`check rm`、`pause`、`cancel`、`resume`、`approve`、`stop`）在连接前按 `ANYCON_AGENT` 拒绝，退出码 5。这些是客户端护栏，权限边界见 [daemon.md § 30.12](daemon.md#3012-rpc)。

`status` 的大纲里，`check` 的执行写「passed」/「failed」，`--verbose` 时再打印命令输出的末尾；`judge` 的执行写选的值和理由；`choice` 写走了哪一支；答过的 question gate 写选的选项和回答，等着回答的打印问题和选项。`check ls` 的表头是 `PROJECT` / `NAME` / `TIME LIMIT` / `COMMAND`，时限用和输入相同的写法（`10m`、`2h`）。运行停在 `hold = judge` 时写明在等判断后端。节点没有公布 `capabilities.flow_routing` 时，`draft` 和 `check` 这组命令报 `unsupported`（退出码 1）。

## 4. 输出约定

- 默认人类可读；`--json` 输出机器可读。流式命令（`attach`、`new`、`clone`）的 `--json` 是 NDJSON，每行一个事件，和 `session.event` 同结构
- 颜色自动检测 TTY：stdout 和 stderr 各自按自己是不是 TTY 决定，`NO_COLOR` 和 `--no-color` 关闭
- `--json` 覆盖所有命令，包括 `config path` / `config edit` / `logs`（NDJSON，`{"line": …}`）
- 全局 `--timeout <秒>`：每个 RPC 的超时（默认 30 秒；`agents --refresh`、`doctor` 放宽到 150 秒）
- 错误到 stderr，格式 `error: <code>: <message>`，`code` 和协议错误码一致
- 退出码：0 成功；1 一般错误（含协议版本不兼容 `protocol_mismatch`、配额 `quota`、`config set` 的 I/O 错误或锁超时、远程传输失步「lost sync; run the command again」）；2 参数错误（含 `invalid` / `invalid_settings`、`config set` 的非法输入、`--short` 与 `--long` 同时给）；3 节点离线；4 未配对 / 未初始化（含 IK 握手无应答但 hub 说节点在线——疑似被吊销，以及公钥不符）；5 权限被拒（`forbidden`，`auto` / 危险模式被节点禁止；账号内接入的码 / 口令不对、请求被拒绝、方式没开启、退避中、口令解锁已锁定等）；130 被 `Ctrl+C` 中断
- 远程传输的背压：CLI 和 daemon / web 一样保留最近发出的信封、收到 `backpressure` 后暂停并按升序原样重发、`rate_limited` 整条暂停（[protocol.md § 3.1](../protocol.md#31-消息大小)）；被退回的信封已不在缓冲里时不原地重握手，直接以退出码 1 结束并提示重跑（CLI 的上行很小，几乎不会发生；也没有「窗口满了暂停」）。`logs -f` 不重复输出、不输出半行、轮转时先把旧文件读完再切换
- 终端输出的安全：**所有来自 agent 和会话的文本**（流式回复、思考、工具输出、用户消息、搜索片段、标题）在写 stdout 前都经过 `safe_text`：ESC、BEL、BS、DEL、其它 C0 / C1（含单字节 CSI、OSC）、单独的 CR、双向覆盖 / 隔离控制符都显示成 `\x1b` 这样的字面转义，只保留 `\n` `\t`（`\r\n` 当 `\n`）；管道（非 TTY）也一样过滤，要原始内容用 `--json`。代价是带颜色的工具输出会显示成 `\x1b[31m…`。审批提示除 2000 字符上限外还有**整条共用的 40 行预算**（标题先占，每个字段至少 3 行），`question` 最多列 30 个选项，超过都注明 `+N lines / choices; press v to view all`
- 连上远程节点后先用 `node.info` 检查协议版本，与本机相差超过一个 minor 报 `protocol_mismatch`；`history` 和 `attach` 补历史的翻页循环有进度保护（一页没带来新事件就报错退出）
- `attach` 的渲染：文本直接输出；工具调用一行灰字 `▸ bash: cargo test`；思考过程默认不显示，`--show-thinking` 开；权限请求高亮并等待按键；turn 结束打印一行用量；`task` 在任务第一次出现和状态变化时各打一行（`▸ workflow started: review`、`✓ workflow completed: review (1500 tokens, 12 tool calls, 7.0s)`；每秒一条的进度快照不打印）；`agent_input`（anycon 写的、交给了 agent 的文字，[daemon.md § 31](daemon.md#31-anycon-写给-agent-的文字)）打到 stderr：一行 `[anycon sent this to the agent: <是哪一种>]`（被截断的加 `, truncated`），下面是原文，每行缩进两格，不混进 stdout 上 agent 的输出；`notice` 的 `command_output` 原样输出，其它 info 级的是一行灰字 `• …`，warning 级的打到 stderr 的 `[warning: …]`；`activity` 的重试 / 压缩状态打到 stderr 的 `[retrying (2/10) in 5s: …]`；`error` 打到 stderr 的 `error: <code>: <message>`，限额类的带恢复时间 `(resets 2027-01-15 08:00:00 UTC)`（UTC，和 `notice` 的 `rate_limit` 一致），只有某个模型的窗口用完（`limit_scope = model`）时再加一句可以换模型，`recoverable = false` 的末尾加 `(fatal)`；`message_delivery { uncertain }`（daemon 无法确认 agent 读到了消息）打到 stderr 的一行 `[warning: message "<消息开头>" may not have been delivered: the agent did not confirm reading it. Send it again if it matters]`（`attach` 和 `history` 都有；回放时没见过那条消息就用 message id），CLI 不会自动重发，要重发就再 `send` 一次；带 `detail.url` 的权限请求显示完整 URL

## 5. `anycon doctor`

逐项检查并给出修复建议，任一失败退出码非 0（没有注册服务、在前台跑 `anycon daemon` 的机器上，服务那一项也算失败）：

| 检查 | 失败时的提示 |
|---|---|
| `config.toml` 存在且合法 | 运行 `anycon init` |
| 密钥文件存在、权限 0600（Windows 没有权限位，只查存在） | 修复权限的命令 |
| hub 可达（`GET /healthz`）、版本兼容 | 网络 / 反代 / 版本 |
| 设备 token 有效（`control.auth` 成功） | 设备可能已被吊销，重新 `anycon init --force` 后配对 |
| daemon 进程在跑、socket 可连 | `anycon service start` |
| 每个 workspace 根一项：主根（`workspace`）可写、`.trash` `.scratch` 存在；每个额外根（`workspace:<路径>`）存在、是目录、可写，daemon 在跑时还要它启动时就带着这个根、`.trash` 在 | 主根：`anycon init` 或修权限；在外接盘上时挂上磁盘。额外根：挂上磁盘 / 建目录。两种根挂上之后，在跑的 daemon 几秒内自动接上；daemon 在跑时，没有响应的根直接按状态报失败（不去碰它）。`workspace_roots`：额外根的配置错误（相同 / 嵌套 / 在数据目录里或包含它 / 文件系统根），daemon 拒绝启动，改掉 `workspace.extra_roots` |
| 每个 adapter 的探测结果（见 [daemon.md § 5](daemon.md#5-agent-探测与能力声明)） | 未安装 / 未登录 / 版本过低各自的命令 |
| 登录 shell 的 `PATH` 能找到这些 agent | 说明 launchd 环境和终端不同，建议在 `config.toml` 写绝对路径（Windows 不跑登录 shell，用 `where.exe` 对照） |
| launchd / systemd 服务 / Windows 计划任务已注册且开机自启 | `anycon service install` |
| 系统睡眠策略（macOS：`pmset` 的 `sleep` 是否为 0 或开了 Wake for network access） | 提示机器睡着了就收不到消息 |
| 节点口令（ADR-36）：是否设置、是否被锁定、连续失败次数 | 被锁定：先看 `anycon audit` 里的 `enroll.failed`，确认是自己输错的再 `anycon passwd --enable`；没设口令只是提示（可选），不算失败 |
| 时钟偏差 < 60 秒 | Noise 不依赖时钟，但短码 TTL 和日志依赖 |
| 附件（`blobs`，ADR-35）：文件数、字节数、进行中的上传；数据目录所在卷剩余空间 ≥ 1 GiB | 磁盘快满了：新的附件上传会被拒绝（`disk_full`），清理磁盘或删掉不用的会话 |
| 更新（`update`）：日常检查开关、最近检查结果、自更新是否可用、当前进度和上次回滚原因 | 总是通过。按安装方式提供升级说明。设置 `update.check`、`update.auto`、`update.remote` 在本机热加载（[daemon.md § 24](daemon.md#24-更新检查)） |

`--json` 输出每项的 `{ id, ok, detail, fix }`，Web 的节点设置页「关于」标签也调用同一个 RPC（`node.doctor`）。

## 6. Shell 补全与手册

`anycon completions <bash|zsh|fish>`；Homebrew 安装时自动装。`anycon help <cmd>` 带示例。

## 7. 不做的

- 不做交互式 TUI（全屏界面）。`attach` 是流式打印，不是终端模拟器（[ADR-1](../decisions.md#adr-1-定位连接层不是开发环境)）
- `anycon mcp` 不暴露权限审批，也不做多 agent 编排：它只给调用方和 CLI / SDK 同等的原语（§ 3.7，[ADR-49](../decisions.md#adr-49-anycon-mcpstdio-mcp-server-是又一个客户端入口不暴露审批不做编排)）
- 不做 `anycon shell` 之类远程执行任意命令的功能。想执行命令，让 agent 做，经过权限审批
- 不在 CLI 里常驻账号登录。CLI 是设备，不是账号：只在账号内接入时临时登录一次，用完就退出（§ 3.3）。账号管理（登录方式、设备列表、邀请）和批准别的设备的接入请求都在 Web UI 里做

## 8. 平台插件与回调

[接入指南](../integrations.md)包含完整示例。以下命令继承通用的 `--json` 输出选项。安装和授权要求在机器主人自己的环境中执行，托管接收和透传必须在本机终端确认。

| 命令前缀 | 行为 |
|---|---|
| `anycon plugin inspect / install / list / uninstall` | 本机检查包、安装、列出或卸载。卸载前要撤销关联连接 |
| `anycon integration configure / pause / resume / revoke` | 本机配置连接及授权的能力。凭据通过隐藏输入、`--secret-file` 或 `--secrets-stdin` 交付 |
| `anycon integration rule / rule-delete / send` | 在本机配置精确匹配的规则，或主动发一段确认过的文字 |
| `anycon integration reception <ID> local / hosted / passthrough` | 本机切换入口。停用托管时缺省排空，`local --discard-queued` 二次确认后放弃积压 |
| `anycon integration forget-endpoint <ID>` | 原入口已无法管理时的本机恢复。两次确认后只解除本机绑定、暂停连接，远端可能继续接收回调。见[丢失设备或服务](../integrations.md#原设备或服务已经丢失) |
| `anycon integration status / inbox / accept / ignore / reply` | 本机或已授权的远程连接可用。回复前检查来源和全文。远程状态不返回回调路径与凭据 |

`integration inbox` 优先列出待处理，`--pending-only` 只列待处理。`--limit` 默认为 40，上限 100。还有下一页时，在相同筛选条件下将 `next_cursor` 传给 `--cursor`。

主动发送或回复的正文最多 8,192 个 UTF-8 字节，平台还可能施加更小的限制。CLI 支持 `--text` 和 `--text-file`，在共享机器上优先使用私有文件，以免把正文留在命令历史里。

`integration accept` 不带 `--description` 时，清单项正文用来信原文；传空串则正文为空。

`integration status` 的 `Dropped automatic messages` 是没能排进队列而丢掉的自动消息份数（规则转发和节点通知），重启后清零。

增删改规则后，若受影响的托管来源尚未确认授权同步，CLI 在标准错误流提示本机已保存、同步完成前可能跳过事件。脚本通过 `integration status --json` 的 `connections[].hosted_authorization_pending` 查看状态。
