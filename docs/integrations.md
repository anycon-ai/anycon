# 用插件接入 GitHub、GitLab、飞书和 Telegram

一个节点可以同时安装几个平台插件。**连接**绑定账号和收发范围，**规则**决定什么事件送到哪里。新连接没有规则。首版每个机器人连接限定一个聊天和可选的 Telegram 话题，同一节点不能重复绑定同一机器人账号。比如只想在构建失败时收到提醒，可以用一个 GitHub 收件连接、一条规则和一个只发消息的飞书连接。仅发送消息不需要公网入口。

### 不接真实账号先试一遍

以下测试使用临时数据目录、回环地址和模拟消息，不会给真实仓库或群聊发消息。

```sh
# 在 anycon-plugins 仓库
cargo test --locked -p anycon-plugins-host-tests
# 在 anycon 仓库
cargo test --locked -p anycon-webhook-receiver
```

第一个测试集启动真实的节点和插件进程，投递模拟的评论，验证多次投递和重复收下只产生一条清单项。第二个测试集覆盖在线透传、离线暂存、重启恢复、确认丢失和 48 小时到期。要接入自己的账号，再从下面的安装步骤开始。

## 1. 在节点上安装插件

插件功能还没有进正式版，0.6.7 里没有 `anycon plugin`。现在要从源码构建 anycon，并让节点改用构建出来的版本运行，CLI 和 daemon 必须来自同一次构建。官方插件在 [anycon-plugins](https://github.com/anycon-ai/anycon-plugins) 仓库，单独构建。开始前先按[快速开始](../README.zh-CN.md#快速开始)初始化节点。安装插件和交付凭据要在节点本机操作。

**先备份数据目录。** 新版本启动时会升级节点数据，之后 0.6.7 打不开它，想换回去只能用备份。只想试一下的话，另开一个节点：先设 `export ANYCON_HOME=~/.anycon-try`，运行 `anycon init`，问到要不要启动服务时选否，再用 `anycon daemon` 在前台运行。后台服务只能有一个，选了是会顶掉正在用的节点。

```sh
# 在 anycon 仓库构建，停掉正式版，备份后让服务改用新构建的版本
cargo install --path crates/cli --locked
export PATH="$HOME/.cargo/bin:$PATH"
anycon service stop
cp -Rp ~/.anycon ~/.anycon-backup
anycon service install

# 在 anycon 仓库旁边构建插件
cd ..
git clone https://github.com/anycon-ai/anycon-plugins
cd anycon-plugins
cargo build --release
export PATH="$PWD/target/release:$PATH"
anycon-plugins package github target/github-plugin
anycon-plugins package feishu-custom target/feishu-plugin
anycon plugin inspect target/github-plugin
anycon plugin install target/github-plugin
anycon plugin install target/feishu-plugin
anycon plugin list
```

`package` 的目标必须是新目录。可单独打包的插件有 `github`、`gitlab`、`feishu-custom`、`feishu-app` 和 `telegram`，清单见 [manifests](https://github.com/anycon-ai/anycon-plugins/tree/main/manifests)。第三方作者可以自行实现[插件协议](spec/integration-plugins.md)。安装前检查包来源、可执行文件摘要、请求的能力及凭据。**插件和 daemon 使用相同的系统用户权限，只安装可信代码。**

以下示例中的编号和名称要换成自己的。配置时按提示输入密钥，也可以用 `--secret-file 名称=私有文件路径`，或用 `--secrets-stdin` 从管道读入键值都是字符串的 JSON 对象。请将输入凭据的文件权限设为仅本人可读，放在仓库外。节点用文件权限保护本机保存的凭据和入口私钥，能访问同一系统账号或备份的人也可能读取它们。不要把密钥、机器人完整 URL 作为 `--field` 或命令行明文传入。

## 2. 把 GitHub Actions 失败发到飞书群

1. 在飞书群添加[自定义机器人](https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot?lang=zh-CN)，打开签名校验。配置时分别输入机器人的完整 Webhook URL 和签名密钥。该插件只发到这一个群。
2. 在 GitHub 仓库创建独立的 Webhook 密钥。Anycon 的 GitHub 登录和这个密钥相互独立。找到仓库的数字 ID，示例用 `123456`。

```sh
anycon integration configure feishu-custom --label "开发群" --capability send.text
anycon integration configure github --label "订单仓库" --capability receive.http \
  --field repository_id=123456
anycon integration status
```

把两个连接 ID 分别填到下面的变量中。工作流 ID 示例为 `8601`。规则按事件和字段精确匹配。自动发送的消息包含你写的公开别名和固定事件名，别名不要包含私密信息。

```sh
GH_ID='GitHub 连接 ID'
FEISHU_ID='飞书连接 ID'
anycon integration rule workflow_run.completed send --source "$GH_ID" \
  --filter workflow_id=8601 --filter conclusion=failure \
  --target-connection "$FEISHU_ID" --source-label "订单服务构建失败"
```

选好[接收方式](#4-选择接收方式)后，在 GitHub 仓库的 Settings → Webhooks 中粘贴回调地址，选择 `application/json` 和 **Workflow runs**，使用同一密钥并保留证书验证。查看平台的投递记录。地址验证不会触发群通知。GitHub [不会自动补发失败投递](https://docs.github.com/en/webhooks/testing-and-troubleshooting-webhooks/redelivering-webhooks)，必要时从投递记录手动补投。

只订阅节点通知时可以跳过 GitHub。下面的规则把标为「完成后提醒」的通知发到开发群，作用范围是整个节点。

```sh
anycon integration rule notice.follow_up send --target-connection "$FEISHU_ID" \
  --source-label "开发机"
```

也可以在本机主动发一条消息。以下示例会让你核对目标和全文，**确认后会发到真实飞书群**。命令返回的是发送任务，稍后用 `status` 查看平台结果。若只想验证配置，看到确认提示时选择否。

```sh
anycon integration send "$FEISHU_ID" --text "订单服务已完成部署"
anycon integration status
```

## 3. 从消息收下任务并回复

收件插件识别 `/todo`，GitLab 例外，用 `/anycon`。命令和任务内容之间要有空白。去掉首尾空白后，正文不能为空，按 UTF-8 计算最多 8,192 字节。超长指令会被忽略。人工发送和回复也有 8,192 字节的上限，平台可能另有限制。长任务建议只发摘要和原帖链接。

**Telegram**　先打包并安装 `telegram`。下面的示例限定一个群和一个发送者，`bot_username` 不带 `@`。按提示提供回调专用的 `secret_token` 和向平台发信的 `bot_token`。只收消息时可以去掉 `reply.text`，无需交付发信令牌。

```sh
anycon-plugins package telegram target/telegram-plugin
anycon plugin install target/telegram-plugin
anycon integration configure telegram --label "开发群任务" \
  --capability receive.http --capability reply.text \
  --field bot_id=12345 --field bot_username=example_bot \
  --field chat_id=-100123456 --field allowed_senders=23456
TG_ID='Telegram 连接 ID'
anycon integration rule message.command inbox --source "$TG_ID"
```

选择接收方式后，在平台通过 [`setWebhook`](https://core.telegram.org/bots/api#setwebhook) 设置同一回调地址和 `secret_token`。也可将含有 `callback_url`、`bot_token`、`secret_token` 三个字符串字段的 JSON 对象通过标准输入管道交给 `anycon-plugins telegram-webhook`。工具保留平台待取更新，替换已有地址需要显式指定 `--replace-existing`。先确认这个 bot 没有其他消费者。修改 Webhook 会影响原接收方。不要在命令历史、日志或截图中暴露包含 bot token 的平台 API 请求地址。

在群里发送 `/todo@example_bot 修复导出时的乱码`。用私聊时配置正数的聊天 ID 并发送 `/todo 修复导出时的乱码`。要接收指定话题，在连接设置中加 `--field thread_id=话题数字ID`。省略该字段时只收话题之外的消息。普通超级群里直接回复某条消息发出的命令不属于话题，照常接收。同一连接主动发消息还需授权 `send.text`，并在发送或规则中指定同一 `--target chat_id=…` 及适用的 `--target thread_id=…`。

**飞书应用机器人**　打包安装 `feishu-app`，使用 `receive.http` 和可选的 `reply.text`。填写 `app_id`、`tenant_key`、`bot_open_id`、`chat_id`、`allowed_senders`，后者是允许发消息的用户 open ID，用逗号分隔。订阅[接收消息](https://open.feishu.cn/document/server-docs/im-v1/message/events/receive)，开启加密，输入 Encrypt Key 和 Verification Token。主动发信还需授权 `send.text` 并在规则或发送命令中指定同一 `--target chat_id=…`。回复需要 App Secret 和应用发消息权限。添加同样的 `message.command inbox` 规则，在群里先提及应用机器人，再输入 `/todo …`。

```sh
anycon-plugins package feishu-app target/feishu-app-plugin
anycon plugin install target/feishu-app-plugin
anycon integration configure feishu-app --label "飞书任务" \
  --capability receive.http --capability reply.text \
  --field app_id=cli_example --field tenant_key=example \
  --field bot_open_id=ou_robot --field chat_id=oc_room \
  --field allowed_senders=ou_alice,ou_bob
APP_ID='飞书应用连接 ID'
anycon integration rule message.command inbox --source "$APP_ID"
```

**GitHub 评论**　在 GitHub 连接的配置中加入 `allowed_senders`，填写允许的数字用户 ID，在平台订阅 **Issue comments**，将 `issue_comment.created` 路由到 `inbox`。授权用户在 Issue 或 PR 会话区发送 `/todo …`。要回信，使用 GitHub App 的回调，增加 `reply.text` 能力，配置 `repository=owner/repo`、`installation_id`、`app_id`，用 `--secret-file app_private_key=…` 传入 PEM 私钥。从单仓库 Webhook 改用 GitHub App 时，新建带有安装 ID 的连接并为它设置规则。仅授权有关仓库及 Issues 写权限。发出的评论对能看到该帖的人可见，还可能触发仓库的工作流。

**GitLab**　节点主动轮询，不用选接收方式，也不用在 GitLab 上建 Webhook。需要一个访问令牌，角色选 Reporter，权限选 `read_api`。要回复 MR 就选 `api`，再加上 `reply.text` 能力。

```sh
anycon-plugins package gitlab target/gitlab-plugin
anycon plugin install target/gitlab-plugin
anycon integration configure gitlab --label "前端仓库" \
  --capability receive.poll --capability reply.text \
  --field base_url=https://gitlab.example.com --field project_id=123 \
  --field allowed_senders=45,67
GL_ID='GitLab 连接 ID'
anycon integration rule merge_request_comment.created inbox --source "$GL_ID"
anycon integration rule pipeline.failed send --source "$GL_ID" \
  --filter ref=main --target-connection "$FEISHU_ID" --source-label "前端主干流水线失败"
```

授权用户在 MR 里评论 `/anycon …`。不用 `/todo`，因为 GitLab 自己有这个[快捷命令](https://docs.gitlab.com/user/project/quick_actions/)，会执行掉整行，不存成评论。

只收得到配置之后发生的事。令牌、事件和限制见 [GitLab 插件说明](https://github.com/anycon-ai/anycon-plugins/blob/main/docs/gitlab.md)。

**审阅和回复**　在 Anycon 核对来源、发送者和正文。收下后得到普通清单项，是否派发由你决定。下面最后一条命令在你确认后会向原帖发消息。

```sh
anycon integration inbox
ITEM_ID='收件条目 ID'
anycon integration accept "$ITEM_ID" --title "修复导出时的乱码"
anycon integration reply "$ITEM_ID" --text "已收下，稍后更新进展"
```

离线后积压较多时，在 Web「待处理」按节点翻看更早的来信。终端用 `anycon integration inbox --pending-only` 只看未处理的消息。默认每页 40 条，最多 100 条。下一页沿用原筛选条件，加上 `--cursor` 和上一页给出的游标即可。无需先收下或忽略新消息。

## 4. 选择接收方式

| 方式 | 在哪里解开 HTTPS | 开发机关机时 |
|---|---|---|
| 本机接收 | 自己管理的 HTTPS 反向代理 | 无法接收 |
| 在线透传 | 节点上的 daemon | 无法接收，不暂存 |
| 托管接收 | 独立接收服务或其前置代理 | 服务继续接收，节点上线再取，最长 48 小时 |

后两种方式由节点主动连出，在支持该功能的 hub 上登记入口。每个连接单独选择。掉线不会自动切换。先完成[节点和公网入口配置](#5-配置节点和公网入口)，以下命令二选一，把 `GH_ID` 换成需要接收回调的连接 ID。

**在线透传**需要节点持有该域名的证书和私钥。转发方能看到域名、网络地址、时刻和流量大小。请核实控制 DNS 和证书签发的运营者。节点离线期间，平台可能放弃投递。

```sh
anycon integration reception "$GH_ID" passthrough
```

**托管接收需要额外信任。** 即使机器在线，接收方也能读到完整回调，包括节点规则不会接纳的私有消息。它会拿到本连接的入站验证密钥，能用共享密钥伪造回调。启用前核对运营者、域名、凭据范围和容量。只在信任该运营者时确认。48 小时仅限制暂存回调，入口有效期间服务还要持续使用入站验证凭据。会话的 Noise 加密不覆盖第三方回调。

```sh
anycon integration reception "$GH_ID" hosted
```

托管服务验证并加密写入队列后才向平台确认，节点确认后移除。每个入口上限 1,000 条或 64 MiB，满额拒收，超过 48 小时未取回的事件会过期。服务还限制每个入口最多 8,000 个判重标记，账号积压上限 256 MiB，服务积压上限 1 GiB，因此也可能提前拒收。节点离线期间没有任务执行或消息发送。平台显示投递成功只表示接收方已接收。查看 `anycon integration status` 核对节点状态和后续投递结果。送达不确定时先查原帖，直接重发可能重复。

## 5. 配置节点和公网入口

### 只用自己的反向代理

在节点执行下面的命令，然后重启 daemon。

```sh
anycon config set integration_listen 127.0.0.1:8959
anycon integration status
```

确认端口已成功监听。反向代理只向这个回环端口转发 `POST /hooks/v1/<随机标识>`，保留原始正文、Content-Type 和平台验证头。把自己的 HTTPS 域名和本机显示的路径拼成回调 URL。这一方式不需要 hub。不要公开 daemon 的控制通道。仅使用下述两种公网入口时，无需配置 `integration_listen`。

### 已有支持 Webhook 的 hub

先完成节点配对，确保运营者已经[开启对应服务](#6-自建-hub-的运营者)。用 `anycon config path` 找到节点配置，加入下面用得到的段落。示例中的域名、路径、节点标签都要替换。只使用托管接收时省略 `[integration_gateway.passthrough]` 整段。

```toml
[integration_gateway]
receiver_url = "https://inbox.hooks.example.net"

[integration_gateway.passthrough]
origin = "https://0123456789abcdef0123456789abcdef.pass.hooks.example.net"
cert = "/home/dev/.anycon/certs/webhook-chain.pem"
key = "/home/dev/.anycon/certs/webhook-key.pem"
```

- `receiver_url` 是独立接收服务的 HTTPS 地址，透传也使用它建立出站隧道。它与 hub 地址分开，不包含子路径或回调路径。
- 透传需要运营者给这台节点分配主机名。证书链和私钥用 PEM 格式，证书须覆盖该主机名，受回调平台信任。私钥只留在这台节点，限制文件权限并安排续期。不要向各节点分发共享的通配符私钥。
- 重启 daemon 后按[第 4 节](#4-选择接收方式)启用所需的模式。在平台上测试实际投递，确认域名解析、证书、路由和校验都可用。节点上显示了地址，仍有可能因为 DNS、证书或代理配置问题收不到事件。

## 6. 自建 hub 的运营者

本版需要从同一份源码构建 hub 和独立接收服务。

```sh
cargo build --release -p anycon-hub -p anycon-webhook-receiver
```

在[现有 hub 部署](deploy.md)上增加以下环境变量。用服务管理器分别给两个进程注入配置。生成两份相互独立的 32 字节随机值，例如分别运行 `openssl rand -hex 32`，存入私有密钥文件或密钥管理服务。不要把生成的值写进仓库、命令历史、工单或公共配置。配置项中的示例地址仅用于说明。

| 配置项 | 哪个进程使用 | 内容 |
|---|---|---|
| `ANYCON_WEBHOOK_SERVICE_TOKEN` | hub 和接收服务 | 相同的 64 位小写十六进制值。用于查询入口授权，和管理员令牌分开 |
| `ANYCON_WEBHOOK_HUB_URL` | 接收服务 | 例如 `https://hub.example.org`，指向这个 hub |
| `ANYCON_WEBHOOK_RECEIVER_ORIGIN` | 接收服务 | 例如 `https://inbox.hooks.example.net`，独立 HTTPS 域名 |
| `ANYCON_WEBHOOK_OPERATOR` | 接收服务 | 用户能核实的实际运营者名称，确认时展示 |
| `ANYCON_WEBHOOK_RECEIVER_LISTEN` | 接收服务 | HTTPS 反代的本地上游，缺省 `127.0.0.1:8960`，只允许回环 |
| `ANYCON_WEBHOOK_STORAGE_KEY` | 接收服务，开托管时 | 第二份 64 位小写十六进制值，单独保护，用于解开入口的验证配置。重启后保持不变 |
| `ANYCON_WEBHOOK_DATA_DIR` | 接收服务，开托管时 | 例如 `/var/lib/anycon-receiver`，独立持久目录，仅接收服务系统用户可访问 |
| `ANYCON_WEBHOOK_PASSTHROUGH_SUFFIX` | hub，开透传时 | 例如 `pass.hooks.example.net`，不填星号。与 hub、接收服务和预览域名隔离 |
| `ANYCON_WEBHOOK_PASSTHROUGH_NODES` | hub，开透传时 | 逐个分配 `完整主机名=节点设备ID`，多项用逗号隔开。主机名用 32 位随机小写十六进制标签加后缀。设备 ID 取已配对节点的 `keys/device-id`，严禁提交 `keys/device-token` |
| `ANYCON_WEBHOOK_PASSTHROUGH_LISTEN` | 接收服务，开透传时 | 例如 `127.0.0.1:8961`，由前置四层代理转发原始 TLS 流量 |

接收服务至少开启一种模式。启动 `anycon-webhook-receiver`，确认它和 hub 分别以独立的系统用户运行。hub 每个节点可同时登记 16 个入口，滚动 24 小时内最多新登记 256 个入口。托管服务每账号最多 64 个入口，整个服务最多 1,024 个。按所选方式配置公网路由。

1. 为 `inbox.hooks.example.net` 配置 HTTPS 证书。对应反代保留原始 Host、Authorization 和验证头，在本机转发至 `127.0.0.1:8960`。开放 `/v1/` 的控制接口，并支持 `/v1/passthrough/` 的 WebSocket 升级。托管还要转发 `POST /hooks/v1/` 下的回调。禁止改写载荷、重定向、自动重放 POST 或缓存响应。
2. hub 会永久保留透传主机名摘要及原账号与节点组合的摘要，账号删除后也不会将该主机名转给其他节点。新设备要分配新名字。为透传主机名配置 DNS 并将公网 TCP 443 的相应 SNI 流量原样转发到 `127.0.0.1:8961`，TLS 在节点终止。此端口不能接收已解开的 HTTP 或附加的 PROXY 协议头。可以使用独立 IP，也可以用支持 [SNI 分流](https://nginx.org/en/docs/stream/ngx_stream_ssl_preread_module.html)的四层入口。限定可信租户，配置连接数、速率和超时限制。

   按来源限制连接数只能在这个前置代理上做。经代理到达接收服务的连接都来自回环地址，接收服务不对回环地址按来源限数，只保留全部透传连接合计 128 条的上限。代理不设限时，单个来源就能占满这个额度，挡住所有节点。以 nginx 为例：

   ```nginx
   stream {
       limit_conn_zone $binary_remote_addr zone=passthrough:10m;
       server {
           listen 443;
           limit_conn passthrough 8;
           proxy_pass 127.0.0.1:8961;
       }
   }
   ```
3. 关闭敏感请求的访问日志、完整路径、请求头、请求体采集和明文落盘缓冲，检查前置代理和监控的配置。让节点、接收服务和 hub 的时钟保持同步。不要把暂存库做成长周期备份。数据库删除可能在日志、快照或介质上留下残余。
4. 在运维环境检查 `GET /v1/offer` 和 `GET /v1/passthrough`，只检查已启用的方式。核对运营者、地址和托管的限制。以专用测试连接走完平台验证、停机收件、再次上线和停用的流程。hub 不可达、账号停用或接收服务无法确认授权时，公网接收可能失败。

## 7. 切换、撤销和排查

先停用平台上的旧订阅，避免改地址过程中漏收。下面的第一条命令会请求停收。托管模式下，节点会继续取回积压，仍按有效规则处理。等状态变成 `local` 再选择其他方式。改用新入口后要在平台更新 URL，退出托管时还要轮换交给过对方的共享密钥。

```sh
anycon integration reception "$GH_ID" local
anycon integration status
```

若已决定放弃未取回的回调，可改用 `anycon integration reception "$GH_ID" local --discard-queued` 并进行第二次确认。**没有恢复按钮。** 接收服务获知撤销后清理对应的配置和积压。操作无法撤回已经发出的消息、节点已经处理的回调或运营者另存的副本。确认停用前保留原配置和节点密钥，服务中断时恢复后再重试。

- 暂停和恢复本机连接用 `anycon integration pause "$GH_ID"` 和 `anycon integration resume "$GH_ID"`。撤销连接用 `anycon integration revoke "$GH_ID"`。先处理公网入口，再执行这些操作。平台侧的订阅和凭据要分别处理。撤销一个插件的所有连接后，才能用 `anycon plugin uninstall github` 卸载该插件。
- 没有收件时，先看平台投递的 HTTP 状态，再查 `anycon integration status`。核对实际接收方式、监听状态、平台订阅的事件、签名配置、账号和聊天 ID、发送人、话题与规则。回调体上限为 1 MiB。
- **修改托管连接的规则前先看积压。** 节点会跳过该来源在旧授权下接收的事件，防止旧消息按新规则发往其他地方。希望按原规则处理的，先等队列清空。规则在本机保存后，节点会立即同步授权。若 CLI 或 Web 提示接收方尚未确认，期间送达的事件也可能被跳过。节点会自动重试同步，提示消失后用一条新事件验证。重复投递同一条可能被去重。
- 队列状态带采样时间，超过一分钟会标为可能过时，无法获取时请勿当作空队列。按最新采样，条数或字节数用到额度的 90%，或最早一条将在两小时内过期，CLI 和 Web 会在查看状态时提醒。节点离线时无法刷新这些数字。节点时钟比某条回调的接收时间落后超过 5 分钟时，这条回调留在队列里不处理。差距小于 5 分钟后节点会处理它，可能是时钟已经校准，也可能是过了足够长的时间。到期、拒收、隔离要分别检查。隔离条目不会挡住后续收件，但仍在队列里占用额度。关闭入口时可以等它到期，或明确放弃所有积压。
- 节点本地的待处理消息、清单和发送队列有自己的[保留策略](spec/integration-plugins.md#51-节点数据)。已过期或缺少节点私钥的密文无法补取。
- 平台拒绝发信凭据会暂停该连接的发送和回复，取消尚未开始的发送。收件仍能继续。恢复平台授权后，在节点上执行 `anycon integration resume "$GH_ID"`。需要换密钥时先关公网入口，等托管队列排空后，用 `anycon integration configure github --id "$GH_ID"` 重新提供完整配置。重配会解除旧条目的原帖回复权限。发送失败的消息需要先查投递记录，再决定要不要手动重发。
- 原帖需要核对时，在 Web 清单详情里查看来源。人工补发前检查平台记录。脚本重试同一次发送或回复时使用相同的 `--request-id`，不要给不同消息复用同一 ID。

### 原设备或服务已经丢失

在原平台关掉旧回调，轮换验证密钥，并在原 hub [撤销入口](spec/hub.md#14-webhook-入口登记)或联系运营者处理。账号侧紧急撤销会放弃队列。重新配对后，如果保留了原本机数据且原 hub 可以确认旧节点或入口已被吊销，透传可用普通的 `reception "$GH_ID" local` 清理登记。托管入口已被吊销时无法再领取积压，需明确选择 `local --discard-queued`。

**仅当无法正常撤销时**，例如原 hub 永久下线、账号已经删除或入口密钥丢失，才使用 `anycon integration forget-endpoint "$GH_ID"`。它要求在本机确认两次，解除本机绑定，丢弃本机持有的该入口领取和解密凭据，暂停连接并取消待发消息。该动作**不会撤销远端入口**，旧服务可能仍持有验证凭据、继续接收回调，节点再也取不回这些积压。未完成远端清理、密钥轮换和重新配置前不要恢复连接。
