# SDK 功能规格

> Python（`anycon`）和 TypeScript（`@anycon/sdk`）两个 SDK，各有两个方向：**客户端方向**（调用节点）和**节点方向**（把自己的 agent 注册为节点）。两个 SDK 的 API 形状保持一致，只按语言习惯调整命名。

## 1. 分层

```
packages/protocol · sdk/python/anycon/_protocol   类型 + JSON-RPC 编解码 + Noise wasm/wheel。无网络、无状态
        ▲
@anycon/sdk · anycon                              连接管理、重连、Promise/async API、事件流
```

Web UI 只用上面那层（[ADR-13](../decisions.md#adr-13-web-ui-不依赖-ts-sdk)）。

## 2. 身份与配对

SDK 是设备。首次使用要配对一次，之后密钥和 device token 存在本地：

```python
# 一次性：在 Mac mini 上 `anycon pair` 拿到短码
await anycon.pair("https://hub.anycon.ai", code="7K3P-Q2MX", name="ci-runner")
# 之后
async with anycon.connect("https://hub.anycon.ai", node="mac-mini") as node: ...
```

- 存储位置：`~/.anycon/sdk/<hub-host>/<profile>/`，`profile` 默认 `default`，环境变量 `ANYCON_PROFILE` 可切（`profile` 只允许 `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` 且不含 `..`，不合法就抛 `invalid_profile`，不改写；`ANYCON_PROFILE` / `ANYCON_HOME` 为空串都当作未设置）。CI 里可以用 `ANYCON_DEVICE_KEY` / `ANYCON_DEVICE_TOKEN` 环境变量直接注入，不落盘
- `code` 接受 16 位或 8 位短码（`anycon pair [--short]`），也接受整条配对链接（取 `#code=` 后面的）。短码只在本地用来算 `match_id` 和 PSK（一次 Argon2id，`derivePairSecrets`，Node / 浏览器 wasm 里约 0.1–1 s），不发给 hub
- 配对完成的判据是 daemon 经加密传输发来的 `pair.ack`，不是 hub 的 `pair_done`：`pair()` 校验 `peer_id` 是自己的正式 id、`node_id` 等于 `pair_done.peer`、`fingerprint` 等于握手得到的公钥指纹，通过才把节点写进存储；30 秒没收到抛 `PairingFailed`，本地已有同 id 但公钥不同的节点时抛 `NodeKeyChanged`（带已存的和新出示的公钥指纹）、旧记录原样保留，用户确认后用 `forgetNode(hubUrl, nameOrIdPrefix)` 忘掉旧记录再配对；同 id 同公钥（吊销后重新配对）允许。节点名取 `pair.ack` 里的（去掉控制字符、限长 64）
- 本地的 device token 被 hub 判为 `invalid` / `revoked`（被吊销、hub 丢了数据）时，`pair()` 丢掉旧 token 和设备 id，用临时连接重新配对，而不是抛 `NodeRejected` 卡住
- **device token 轮换**（[hub.md § 5](hub.md#5-设备与设备-token)）：`pair()` 记下 hub 签发 token 的时间（`StoredIdentity.tokenIssuedAtMs`）。身份由 SDK 自己存着（`pair()` 写的，或你传的 `storage`）时，`connect()` / `Client.open()` 认证成功后若 token 满 30 天就自动轮换：发 `rotate_token`，收到 `token_rotated` 后把新 token 和新签发时间在**一次** `storage.set` 里写回身份记录（`FileStorage` 是临时文件 + rename、0600），再用新 token 重连。没有签发时间的老记录、以及签发时间在未来（时钟被拨回过）的，都当作很旧，下次连上换一次。回复没等到就 75 秒后重发：一条连接上头 3 次发送各隔 75 秒，之后每小时复查一次（长连接可以几十天不重连，不能只在认证时看一次；hub 一直不回复时也不会刷屏），每条新连接重新计次。重发有用的情形：请求被当作「太频繁」忽略了，或者回复在同一条连接上丢了（hub 记着这条连接用的已经是新 token）；**重连之后不行**：用旧 token 认证的连接不能轮换（hub.md § 5），回复丢了又在 60 秒宽限内用旧 token 重连的话不能再请求，宽限一过要重新配对。hub 在回复之前就已经轮换了，旧 token 只再保留 60 秒，所以刚发出请求就 `close()` 会多等最多 2 秒让回复落盘。写存储失败不致命：新 token 仍留在内存里供本进程重连，事件里 `persisted: false` 并带 `persistError`
- **凭据来自环境变量**（`ANYCON_DEVICE_KEY` / `ANYCON_DEVICE_TOKEN`）时**不自动轮换**：SDK 没有地方存新 token，换了没保存就等于把设备锁在外面（旧 token 60 秒后失效，只能重新配对并吊销旧设备）。要轮换就自己调 `client.rotateToken()`，保存返回值（或 `tokenRotated` 事件 / `onTokenRotated` 回调）里的 `deviceToken`。被别人抢先轮换的后果见 hub.md § 5
- `node=` 接受节点名或 id 前缀；只配对了一个节点时可省略
- 一个 SDK 进程可同时连多个节点，每个节点一条独立的 Noise 会话

## 3. 客户端方向

### 3.1 Python

```python
import anycon

async with anycon.connect(hub, node="mac-mini") as node:
    info     = await node.info()                      # node.info
    agents   = await node.agents.list()               # agent.list → [AgentInfo]
    projects = await node.projects.list()
    job      = await node.projects.clone("git@github.com:me/app.git")
    linked   = await node.projects.link("~/work/app")    # workspace.link；browse() / unlink() 同理
    async for p in job.progress(): ...
    await job

    session = await node.sessions.create(
        project="app", agent="claude-code",
        settings={"model": "opus", "thinking": "high", "mode": "acceptEdits"},   # 值来自 agents.list()
    )

    # 发送并消费事件流；turn 结束时迭代结束
    async for ev in session.send("跑一下测试，把失败的修了"):
        match ev:
            case anycon.TextDelta(text):           print(text, end="")
            case anycon.ToolCall(name, input):     ...
            case anycon.PermissionRequest() as req:
                await req.allow()                  # 或 req.deny("别删文件") / req.allow_session()
            case anycon.TurnDone(usage):           print(usage)

    # 不想手动处理权限：
    session = await node.sessions.create(..., on_permission=anycon.policies.allow_reads_deny_rest)
    result = await session.run("把 README 翻译成英文")   # 发送 + 收完 + 返回最终文本

    ref = await node.upload_image(png_bytes, name="shot.png")    # blob.* 分块上传 → AttachmentRef（见 § 3.2「附件」；任意文件用 upload_file）
    async for ev in session.send("这张图里是什么？", attachments=[ref]): ...

    await session.set_settings(model="sonnet")          # 下一 turn 生效
    await session.set_settings(clear=["thinking", "max_turns"])   # 清除（恢复为未设置）要在 clear 里点名，缺省 / None 是「保持」
    await session.cancel()
    history = await session.history(after_seq=0)
    await node.sessions.get("sess_…")                   # 重新拿到已有会话
```

- `send()` 返回异步迭代器，迭代到 `TurnDone` / `Error` 结束；中途 `break` 不取消 turn，只是不再消费（事件仍被 daemon 持久化）。已归档的会话 `send()` 抛 `invalid`（`reason = "archived"`），先 `unarchive()`；会话在运行或等审批时 `archive()` 抛 `busy`
- `run()` 是便捷封装：发送、按 `on_permission` 策略自动答复、返回拼接的文本和 usage
- `on_permission`：协程 `(req) -> Decision`，没给时权限请求作为事件抛给调用方；两者都没处理的请求在 `permission_timeout`（默认 10 分钟）后由 SDK 代答 `deny`，避免 agent 永远挂着
- 节点离线：`connect()` 成功但 `node.online` 为 False；调用会抛 `NodeOffline`。`wait_online(timeout)` 等上线
- 多个客户端同时在线时，别的设备答复的权限请求以 `PermissionResolved` 事件出现
- 同步包装器 `anycon.sync.connect(...)` 后补，内部跑一个事件循环线程

### 3.2 TypeScript

```ts
import { connect } from "@anycon/sdk";

const node = await connect(hub, { node: "mac-mini" });
const session = await node.sessions.create({ project: "app", agent: "claude-code",
                                             settings: { model: "opus" } });
for await (const ev of session.send("跑测试")) {
  if (ev.type === "text_delta") process.stdout.write(ev.text);
  if (ev.type === "permission") await ev.allow();
}
await node.close();
```

Node 用 `ws`，浏览器用原生 WebSocket，同构；事件类型从 `packages/protocol` 导出，和 Web UI 共用。

**权限的便捷路径不会悄悄扩大授权**：事件上的 `ev.allow()` 只选 `allow_once`，没有这个选项时抛 `no_matching_option`；`ev.allowSession()` 没有 `allow_always` 时退回 `allow_once`（只会收窄）。内置策略 `policies.allowAll` 只放行 `tool` / `other` 类请求，**不放行 `mode_change` 和 `plan`，也不代答 `question`**；需要时显式用 `policies.allowAllWith({ modeChange?, plan? })`。策略回调抛异常、或策略要的决定无法执行时，`Node` 发 `permission_error(error, request)` 事件，请求仍按超时 deny，不会被吞掉。

**事件**：`Node` 是 `EventEmitter` 风格，除 `online` / `offline` / `permission` / `session_changed` 外有两个报问题的事件：`permission_error`（上面）和 `error`（非致命的通道问题，payload 是 `AnyconError`）。hub 的 `dropped { seq, reason }` 每连接每秒至多一条，是「发错东西」的信号，**不据此逐条重发**：`error` 事件收到 `envelope_too_large`（分片之后仍超限，说明 hub 的 `ANYCON_MAX_ENVELOPE_BYTES` 比一片还小）时进行中的请求失败、通道重新握手；`not_paired` 变成 `NodeRejected`。

**重连后补事件**：通道重新建立（`ready`）后，`Node` 对每个有订阅者（进行中的 `send()` / `events()`）的会话重新 `session.watch`，再用 `session.history`（分页）补上「最后一次交付的 seq」之后的事件。补历史期间到达的实时事件先扣住（和 `events({ fromSeq })` 同一个闸门），补完后按 seq 接在历史后面，所以订阅者看到的 seq 严格递增、每个一次。补历史没补完时看通道还在不在：通道没了（节点不在线，或错误是 `ConnectionError` / `NodeOffline`，最常见的是补历史期间又断了一次）→ 扣住的实时事件**丢掉**，已交付的最后一个 seq 不动，下一次 `ready` 的补历史从那里补起，丢掉的和断线期间错过的一起补回（daemon 持久化事件）；通道还在、别的原因失败（比如 `history` 答 `internal`）→ 扣住的事件照样按序放出，没补上的历史留下一个空档，之后用 `session.history({ afterSeq })` 取回。补历史的错误 `Node` 不向外报。`session.event` 里被丢掉的 `permission` 事件会随下一次补历史重新交付并交给权限策略；`permission.request` 通知由 `Node` 直接处理，不经过会话的事件分发，不受影响。

**设备 token 轮换**（策略见 § 2）：`Client` 的事件除 `connected` / `disconnected` / `error` 外有 `tokenRotated(rotation)`，`rotation` 是 `{ deviceToken, issuedAtMs, persisted, persistError? }`，每次轮换成功（自动的，或 `client.rotateToken({ timeoutMs? })` 触发的）各一次。`ClientOptions.onTokenRotated` 是同一时刻的回调：在 `connect()` / `Client.open()` 里直接传，不会错过 `open` 返回之前就发生的轮换；回调抛错或返回被拒的 promise 都被吞掉，不影响连接。

```ts
const client = await Client.open(hub, {
  // 凭据来自环境变量时，SDK 不会写存储，新 token 要在这里自己存
  onTokenRotated: ({ deviceToken }) => secrets.put('ANYCON_DEVICE_TOKEN', deviceToken),
})
await client.rotateToken()   // 按需轮换；自动轮换只针对 SDK 自己存着的身份
```

`rotateToken()` 等到新 token（默认 10 秒）并返回同一个对象；已有请求在等回复时返回同一个 promise、不重复发。没连上 hub 抛 `not_connected`，hub 不回复（同一设备 1 分钟内的第二次请求被忽略、这条连接是用旧 token 认证的，或 hub 不支持轮换）抛 `rotate_timeout`，等待期间断线或 `close()` 则失败（hub 可能已经轮换过而回复没到：旧 token 还有 60 秒，但用它重连上来的连接不能再轮换，宽限一过要重新配对）。超时之后才到的回复照样处理：hub 已经换了，新 token 不能丢。`connect()` 返回的 `Node` 不暴露 `Client`，要按需轮换用 `Client.open()`。`ClientOptions.tokenRotation`：`auto: false` 关闭自动轮换；`maxAgeMs` / `retryAfterMs` / `recheckMs` / `closeWaitMs` 调整各项时间（主要给测试用）。

**背压与速率**（[protocol.md § 3.1](../protocol.md#31-消息大小)）：SDK 把最近发出的 `data` 信封原文留在一个**在途窗口**里（默认 16 MiB，`resendBufferBytes` 可调）：发出不满 10 s（`resendRetainMs`）的和等待重发的永不逐出，窗口满了就暂停发新的、等最老一批过了 10 s 再继续，不逐出。收到 `backpressure { to, seq }` 只暂停那个节点（新请求排队），等 `retry_after_ms`（最近一条 `rate_limited` 给的，封顶 30 s；没有就 100–300 ms 加抖动，连续几轮翻倍到 ×8），然后把所有被退回的 `seq` 按升序**原样**重发，再放行排队的请求。`rate_limited` 是「整条 hub 连接暂停多久」的提示，所有节点共享（之后才连上的节点也要等；取较大值，重连清零）：不让请求失败、不重新握手、不发 `error`。被退回的 `seq` 已不在窗口里 → 丢传输、重新 IK（SDK 不发 RESET 占位帧，hub 转发新的 `handshake` 时会清掉粘住集合）；旧传输的 `backpressure` 被忽略。握手本身被退回时不重发也不重置，按同样的退避（300–1000 ms 起、翻倍、封顶 30 s，不早于 `rate_limited` 过期）延后再发起，这一次不占握手重试次数。

**返回类型以方法注册表为准**：`projects.rename()` 返回 `RenamedProject`（`{ from, to }`）；`session.rename / archive / unarchive / restart / promote` 返回空对象；`archive` / `delete` 可带 worktree 处置（见下面「worktree 与 git」）。

**worktree 与 git**（ADR-34，[daemon.md § 10.1](daemon.md#101-每会话-worktree)）：

```ts
const s = await node.sessions.create({ project: "app", agent: "claude-code", prompt: "fix the login redirect",
                                       workspace: { mode: "worktree", base: "origin/main" } });
s.worktree;                                   // { id, branch, base, base_sha, path, state }，state 起初是 "creating"
await s.gitStatus({ includePr: true });       // session.git_status
await s.diff();                               // { from_sha, files }；s.diff({ against: "uncommitted", path: "src/a.ts" }) 带 patch
await s.syncBase();                           // { outcome, commits, conflicts }；s.syncBase({ abort: true })
await s.archive({ worktree: "auto" });        // auto | keep | remove；s.delete({ worktree: "remove", deleteBranch: true })
await node.projects.branches("app");          // workspace.branches
await node.worktrees.list({ project: "app" }); // workspace.worktrees；node.worktrees.remove(id, { force, deleteBranch })
```

`sessions.create` 不带 `workspace` 就是在项目目录本身工作（线路缺省 `local`），SDK 不替调用方读节点的 `worktree.default`。`create` 现在也接受 `prompt`（创建后立即发第一条消息）：`message_id` 由 SDK 生成 uuid v4，也可以用 `messageId` 自己给——它是 `create` 的幂等键，超时重试时传同一个，daemon 返回第一次创建的会话；空串 `prompt` 当作没有。`create({ prompt })` 不替调用方收第一个 turn：用 `s.events({ fromSeq: 0 })` 从头看（补历史期间到达的实时事件先扣住，补完按 seq 合并，消费者看到的 seq 严格递增、不重复）。`node.worktrees.list()` 直接返回 `WorktreeInfo[]`（和 `projects.list()` 一样解包）。`Session.worktree` 随 `session.changed` 更新，通知里不带 `worktree` 时保持原值。Python 的 API 形状相同（`workspace={"mode": "worktree"}`、`git_status(include_pr=True)`…），随 Python SDK 一起实现。

**附件**（[ADR-35](../decisions.md#adr-35-附件经-blob-通道传到-daemon消息只带引用)、[ADR-44](../decisions.md#adr-44-非图片附件落到会话工作目录)，[protocol.md § 5.6](../protocol.md#56-附件--blobadr-35)）：图片或任意文件先经 blob 通道传到 daemon，消息只带引用。agent 原生收的类型（`capabilities.attachments`，一般是四种图片）由 daemon 交给 adapter，图片作为图片交给模型；其它文件由 daemon 复制进会话的工作目录（`.anycon/attachments/<session_id>/`），路径写在发给 agent 的文字末尾，所以任何 agent 都能用。

```ts
const ref = await node.uploadImage(bytes, { name: 'shot.png' })          // → AttachmentRef { blob_id, name, mime, bytes, width?, height? }
const doc = await node.uploadFile(pdfBytes, { name: 'spec.pdf' })         // 任意文件；不是图片的没有 width / height
if (acceptsAttachment(await node.info(), agentInfo, doc.mime)) { … }      // 节点带 `file_attachments`（任何类型），或这个 mime 是 agent 原生收的
for await (const ev of session.send('这张图里是什么？', { attachments: [ref] })) { … }   // 有附件时文字可以是空串
await node.sessions.create({ project: 'app', agent: 'claude-code', attachments: [ref] })   // 第一条消息只有图也行
const { ref: meta, bytes: data } = await node.downloadAttachment(userMessage.attachments[0])   // 历史里的图（blob.get 分页）
await node.discardAttachment(ref)                                         // 传了但不发（不丢的话 daemon 24 小时后回收）
```

- `uploadFile(bytes, { name, mime?, signal?, onProgress?, requestTimeoutMs? })`：任意文件。`mime` 缺省时先按文件头认四种图片，再按扩展名查一张常见类型的小表（`pdf` `txt` `md` `csv` `json` `html` `yaml` `zip` `gz` 和常见源码等；四种图片的扩展名不在表里——图片只认文件头），都不中就是 `application/octet-stream`。给了 `mime` 时先检查格式（`type/subtype`、RFC 6838 的字符、不带参数、≤ 127 字节，转小写），不对抛 `AnyconError('invalid_mime')`、什么都不发（SDK 比 daemon 严：daemon 对不成形的 mime 记成 `application/octet-stream`、不报错）。从不抛 `unsupported_image`。上传流程和 `uploadImage` 相同，两者共用一条队列。单个文件默认 ≤ 10 MiB（`node.info()` 的 `attachment_limits.max_bytes`）、每条消息至多 20 个且合计 ≤ 20 MiB。
- agent 原生收的类型交给 adapter，其余的 daemon 复制到会话工作目录并把路径附在发给 agent 的文字末尾（ADR-44）；`user_message` 事件里仍是你发的原文和附件元数据。节点带 `capabilities.file_attachments` 才收这些，旧节点上不原生收的类型 `send()` / `sessions.create()` 得到 `RpcError`（`unsupported`）。复制失败（磁盘满、`.anycon/attachments` 被换成符号链接…）时这一轮以 `error { code: 'attachment_failed' }` 结束，重发即可。
- `uploadImage(bytes, { name, mime?, signal?, onProgress?, requestTimeoutMs? })`：`blob.put_begin` → 按 daemon 给的 `chunk_size`（512 KiB）切块、**最多 2 块在途**的 `blob.put_chunk` → `blob.put_end`，返回 daemon 的记录（宽高由 daemon 读文件头得出），原样放进 `send` / `create`。同一个 `Node` 上的上传**排队、一次一张**（ADR-35「2026-10 修订」：每节点 1 张在上传、2 块在途，「允许」「停止」最多排在约 1.4 MB 后面）。超时（每块默认 90 秒）/ 掉线的块各自重试 2 次（掉线时先等节点重新上线），daemon 的明确答复不重试（块答 `finalizing` 说明 `put_end` 已经接手，SDK 不再发块、直接 `put_end` 拿结果）；失败、或 `signal` 中止时尽力 `blob.discard`。`onProgress(sent, total)` 从 `(0, total)` 开始、以 `(total, total)` 结束。
- **SDK 不缩放、不重编码图片**（Node 没有通用的图片编解码，浏览器的规整规则在 Web 里）：调用方自己把图控制在**长边 ≤ 2000 px、单张 ≤ 约 1.5 MiB**。硬上限是 daemon 的每张 10 MiB（`sessions.max_attachment_bytes`）、每条消息至多 20 张且合计 ≤ 20 MiB；Claude 单张 base64 后约 5 MB、一次请求超过 20 张时每张长边 ≤ 2000 px，而且图一旦进了 Claude Code 的会话历史，之后每个 turn 都会带着它重发——大图很快会让会话超过请求体上限。
- daemon 是唯一的校验点：`uploadImage` 在 `mime` 缺省时按文件头（magic bytes）判断类型，认不出、或者给的 `mime` 不是四种图片之一，抛 `AnyconError('unsupported_image')`、什么都不发（daemon 什么类型都收，不在本地拦的话一张 BMP 会悄悄变成普通文件）；名字、大小、SHA-256、声明为图片时的文件头都由 daemon 判。`acceptsAttachment(node, agent, mime)` 是这条规则：节点带 `file_attachments` 就收任何类型，否则只收 agent 原生收的（`isNativeAttachment(agent, mime)`：`AgentInfo.capabilities.attachments` 点名了这个 mime，不分大小写）。
- 附件被拒抛 **`AttachmentError`**（`RpcError` 的子类，`code` 不变，`reason` 收窄成 `AttachmentErrorReason`）：`too_large`（`invalid`：单张或每条消息合计超限）、`quota`（`busy`：没被引用的 blob 全节点超过 1 GiB——先发出去或 `discardAttachment()`）、`disk_full`（`busy`：daemon 的数据盘快满了）、`blob`（`not_found`：引用的 blob 已被回收 / 丢掉——重新上传）、`blob_in_use`（`invalid`：已经用在**别的**会话里，一张图只属于一个会话）、`in_use`（`invalid`：`discardAttachment` 一个已被引用的）、`finalizing` / `incomplete` / `hash_mismatch` / `mime_mismatch`（`invalid`：`put_end` 的收尾和校验）。没有 `reason` 的 `busy`（这台设备同时进行的上传超过 8 个）、`unsupported` 仍是普通 `RpcError`。
- `send` 的 `messageId` 幂等：重发同一条消息时附件也要一样（否则 `invalid`）；`create` 带 `messageId` 的重试先按幂等返回第一次建好的会话，不会因为附件已经绑定而得到 `blob_in_use`。

**清除设置**：`session.setSettings(settings, { clear? })`。`settings` 是增量（缺省的字段保持），要把某个值清掉（恢复为未设置 / agent 默认）在 `clear` 里点名：`['model', 'thinking', 'mode', 'env', 'system_prompt_append', 'max_turns', 'max_budget_usd']`，见 [daemon.md § 6](daemon.md#6-会话选项)。

**分叉会话**：`const child = await node.sessions.fork({ sessionId: s.id, prompt: 'Try another approach' })`。参数类型是 `ForkSessionParams`；`prompt`、`attachments`、`messageId` 和 `onPermission` 同 `sessions.create`。可省略第一条消息。工作位置和设置继承来源，可用 `workspace` 和增量 `settings` 覆盖，也可用 `clear` 按 `session.setSettings` 的规则清除指定设置。worktree 来源只指定新分支名时，仍沿用源分支的提交作为起点和源 worktree 的比较基准。节点用 `capabilities.session_fork`、agent 用 `capabilities.fork` 声明支持。`atTurn` 从源会话那一轮（`turn_done` 的 `turn_id`）结束时的对话分叉，只固定对话、不回退文件，节点用 `capabilities.session_fork_at_turn` 声明支持；能不能分可以先用原始 RPC `session.fork_check` 问。返回的 `Session.summary.forked_from` 记录源会话和历史水位；新会话本身的 `events()` / `history()` 只包括自己的事件。原始 RPC 类型 `SessionForkParams` 和 `SessionForkSource` 同时从 SDK 导出。

**导入原生会话**：`node.sessions.listNative({ project: 'app', agent: 'codex', limit: 30 })` 返回 `SessionImportListResult`，把 `next_cursor` 作为下一次的 `cursor`。使用 `node.sessions.import({ project: 'app', agent: 'codex', agentSessionId, copy: true })` 返回 `Session`，`session.summary.imported_from` 记录来源。`ImportSessionParams` 可选 `settings`，缺省 `copy` 为接管。接管同一原生会话时终端和 anycon 可以同时写入，终端仍开启时用副本。副本需要 `AgentInfo.capabilities.fork`，两种模式均需要节点的 `session_import` 和 agent 的 `import` 能力。SDK 也导出 `NativeSession`、`SessionImportListParams`、`SessionImportListResult`、`SessionImportParams`、`SessionImportSource`。

**回退**：`await session.rewindCheck(messageId)` 检查目标和两个范围，`await session.rewind(messageId, 'both')` 执行；省略范围时为 `conversation`。`SessionRewindCheckResult`、`SessionRewindResult` 和原始 RPC 类型从 SDK 导出。通过 `node.info().capabilities.session_rewind` 和 agent 能力判断是否支持。历史及实时流提供 `rewind`，原事件仍可读。文件恢复不完整时，原始 RPC 错误的 `data.partial` 表示工作目录可能已部分恢复。文件已完整恢复而对话回退失败时，错误的 `data.rewind_result` 给出成功的文件范围结果。

### 3.3 TS Twin 客户端

**已实现。** `Node.twin` 封装 daemon § 26.1–§ 26.8：`get()` → `TwinGetResult`，`set(TwinSetParams)` → 同一形状，`wake()` → `void`，`dryRun(RequestOptions?)` → `{ run }`，`runs(TwinRunsParams = {})` → `{ runs }`，`stats(TwinStatsParams = {})` → `{ days }`（`twin.stats`，`capabilities.twin_stats`），`deleteRuns({ from_ms, to_ms })` → `{ deleted }`（`twin.delete_runs`，`capabilities.twin_delete_runs`），`questions(TwinQuestionsParams = {})` → `{ questions }`，`answer({ id, answer })` → `TwinQuestion`；`get(TwinGetParams = {})` 和 `set` 的 `requester` 读 / 改一条 Twin 连接的范围（被使用的节点上，值是 Twin 设备的设备 id，[daemon.md § 27.3](daemon.md#273-b-上twin-设备能做什么)）。Twin 连接（[daemon.md § 27](daemon.md#27-twin-连接)）：`node.twinLinkCode()` → `{ code, expires_ms }`（`node.twin_link_code`，在被使用的节点上）；`twin.link({ code, node_id })` → `TwinLink`、`twin.links()` → `{ links }`、`twin.unlink({ node_id })` → `void`（在使用别的节点的那一端），`twin.peerStatus()` → `TwinPeerStatus`（被使用的节点上，只有 Twin 设备能调）。短码是秘密：只把 `twinLinkCode()` 的结果直接交给 `twin.link`，SDK 不缓存、不写日志，调用方也不应显示或存下它。SDK 事件 `twin_changed` / `twin_question` 分别透传 `twin.changed` / `twin.question` 的通知体（含回答和作废）。不缓存、不重放；节点离线时失败，旧节点回 `unsupported`，调用方据 `capabilities.twin` 决定是否提供入口。类型直接引用协议，并从 SDK 入口重导出 `Twin*` 和 `TodoHandler`，不另建平行模型。

`dryRun` 同步等分拣完成，缺省 RPC 时限 16 分钟，覆盖判断后端最长 15 分钟的时限；可用 `RequestOptions.timeoutMs` / `signal` 覆盖 / 取消等待。试跑计一次判断调用、留运行记录但不执行；`wake` 的应答不代表已经完成唤醒。运行记录按 `before_ms` 翻页，问题用 `open_only` 过滤，字段和返回值保留协议命名。`TwinDecision` 的 `note?` / `question?` / `options?` 原样透传，分别用于派发的补充说明、问你或问顾问的问题及问你的选项；它们和理由都是模型输出，只作为不可信纯文字展示。

`todos.add` / `update` 的 `handler` 使用协议的 `me | twin`；界面应先让人看过并收下 agent 项（`todo.update { id, reviewed: true }`），收下后再提供 `handler: twin` 的操作。daemon 也接受明确请求的原子收下并移交，但 SDK 不替调用方自动收下。所有 Twin 写权限和范围校验由 daemon 负责，SDK 不提供任何代答权限请求的 Twin 路径。

**周期项的跨次状态**（[daemon.md § 26.11](daemon.md#2611-周期项的跨次状态)，`capabilities.todo_repeat_state`）：`node.todos` 上的薄封装，参数和结果直接是协议类型。`repeatPreview(TodoRepeatPreviewParams)` → `TodoRepeatPreviewResult`（模板编辑表单的分段预览和可复制的说明）；`stateGet(id, key)`、`stateSet(id, key, value = '')`、`stateDelete(id, key)`、`stateList(RepeatStateListParams)`（一页，翻页由调用方用 `after` 做）、`stateUnseen(id, keys)`、`stateClear(id)`，`id` 是模板或它复制出来的项。SDK 是给人用的客户端：这些封装不带 `agent` / `origin_session`（需要时用 `stateList` 的参数对象或直接发 RPC）。事件 `todo_state_changed` 透传 `todo.state_changed`（`{ id, count }`，不带键和值）。不缓存；旧节点回 `unsupported`。

### 3.4 TS 流程客户端

`Node.flows` 封装 [daemon.md § 30.12](daemon.md#3012-rpc) 的 RPC。客户端在 `(await node.info()).capabilities.flow === true` 时显示入口。旧节点答 `unsupported`，SDK 透传 RPC 结果和错误。

| 操作 | 方法 |
|---|---|
| 定义 | `list()`、`get(id)`、`validate(params)`、`put(params)`、`delete(id)` |
| 运行 | `start(params)`、`runs(params = {})`、`runGet(params)`、`runCancel(id)`、`runPause(id)`、`runResume(params)`、`gateAnswer(params)` |
| 节点设置 | `configGet()`、`configSet(params)` |
| 起草和检查命令 | `draft(params, options?)`、`checks(params = {})` |

参数对象和结果保留协议字段，类型来自生成的协议类型。用 `before_ms` 翻运行列表，用 `after_seq` 翻一次运行的执行记录。

`draft` 和 `checks` 要节点公布 `capabilities.flow_routing`（[daemon.md § 30.18](daemon.md#3018-check-步骤)、[§ 30.20](daemon.md#3020-起草)）。`draft` 同步等判断后端起草完，缺省 RPC 时限 16 分钟（一次起草最长是判断后端时限的两倍，后端的时限设得长时调用方要自己给更长的 `timeoutMs`），可用 `RequestOptions.timeoutMs` / `signal` 覆盖或取消等待；取消等待不取消节点上的调用，它照常计入每天的判断调用次数。结果里的 `flow` 没有保存，也没有 `id`：调用方看过、改过之后自己生成 UUID 再 `put`。`checks` 只读：SDK 是经 hub 连接的客户端，定义检查命令的方法只在节点的本机通道上，SDK 没有对应的封装。`gateAnswer` 的 `choice` / `answer` 用于提问形式的 gate（[daemon.md § 30.9](daemon.md#309-gate-步骤)）。`flow_changed`、`flow_run_changed`、`flow_run_exec` 分别透传 `flow.changed`、`flow.run_changed`、`flow.run_exec` 的完整通知体。客户端按 `(run_id, exec.seq)` 整条替换执行记录。

并行（[daemon.md § 30.21](daemon.md#3021-并行)）不加方法：`parallel` 构件和 `map` 的 `parallel` / `resolve` 走 `put` / `validate`，车道和合并在 `FlowRun.lanes`、`FlowExec.lane` / `merge` 里，冲突的恢复是 `runResume` 的 `merge`。节点没有公布 `capabilities.flow_parallel` 时，调用方不要保存带这几样的定义：旧节点拒绝 `parallel`，却会忽略 `map` 的两个字段、按串行跑。SDK 不替调用方检查。

### 节点更新

`await node.info()` 的 `capabilities.update` 表示节点有 `update` 状态。订阅 `node.on('update_changed', listener)` 接收状态和已知版本变化。`await node.update()` 请求安装已发现的正式新版，返回已接收的状态。机器本地的远程开关、安装方式、回滚记录和空闲条件均由 daemon 执行。SDK 只建立到节点的通道，资产下载由 daemon 完成。见 [daemon.md § 24](daemon.md#24-更新检查)。

## 4. 节点方向（自定义 agent）

SDK 进程本身就是一个 daemon 节点：对 hub 来说是一台 `kind = sdk` 的设备，对客户端来说实现了内层协议的 daemon 侧子集。

```python
import anycon

@anycon.agent(name="my-twin", options=[
    anycon.Option.select("model", choices=["small", "large"], default="small", live=True),
])
async def my_bot(session: anycon.AgentSession, prompt: str):
    yield anycon.Thinking("想一下…")                   # → thinking_delta
    yield "你说的是：" + prompt                         # → text_delta
    ok = await session.ask_permission(kind="shell", detail={"command": "ls"})
    if ok:
        yield anycon.ToolCall("ls", {"cwd": session.cwd}, category="shell")
        yield anycon.ToolResult(output="…")
    yield anycon.Done(usage={"input_tokens": 10, "output_tokens": 20})

anycon.serve(hub="https://hub.anycon.ai", name="twin-host", workspace="~/twins")
```

- `serve()` 首次运行打印短码（和 `anycon pair` 一样），之后用存下来的密钥
- 一个进程可注册多个 `@agent`，`agent.list` 返回全部
- `workspace` 可选。给了就和 daemon 一样有项目模型（文件夹即项目）；不给则 `node.info.capabilities.workspace = false`，客户端只能开 scratch 会话
- 会话历史由 SDK 存在 `~/.anycon/sdk/.../sessions.db`（SQLite），实现 `session.list` / `history`，客户端体验和 daemon 一致
- `session.ask_permission()` 阻塞直到任一客户端答复
- `session.messages()`：多 turn 时拿到后续用户输入（async iterator），不实现则每条消息新起一次函数调用
- 并发：每个会话一个 task，上限 `max_concurrent`，默认 4
- TS 版节点方向 v0.3

## 5. 错误

| 异常 | 含义 |
|---|---|
| `PairingRequired` | 本地没有该 hub 的设备身份 |
| `PairingFailed(reason)` | 配对失败：短码不存在 / 过期、握手失败、`pair.ack` 超时或与 hub 告知的不一致（不保存任何东西）、与本地已有节点的公钥冲突 |
| `NodeOffline` | 节点不在线 |
| `NodeRejected` | Noise 握手失败，设备被吊销或 daemon 重装 |
| `AnyconError('rotate_timeout' \| 'not_connected')` | `client.rotateToken()`：hub 没有回复新 token，或还没连上 hub，见 § 3.2「设备 token 轮换」 |
| `NodeKeyChanged` | 配对时发现本地已有同 id 节点但公钥不同（daemon 重装、或有人冒充）：不覆盖，`forgetNode` 之后再配对 |
| `AgentUnavailable(reason)` | agent 未安装 / 未登录 / 被禁用 |
| `SettingsInvalid(field, reason)` | 模型 / 思考 / 模式 / 选项不被该 agent 接受 |
| `NodeBusy` | 并发上限 |
| `ProtocolMismatch(ours, theirs)` | 版本不兼容 |
| `AttachmentError(code, reason)` | 附件被 daemon 拒绝（`blob.*`，或 `send` / `create` 核对附件），`RpcError` 的子类：`reason` 是 `too_large` / `quota` / `disk_full` / `blob` / `blob_in_use` / `in_use` / `finalizing` / `incomplete` / `hash_mismatch` / `mime_mismatch`，见 § 3.2「图片附件」 |
| `RpcError(code, message)` | 其他协议错误，`code` 与 protocol.md 错误码一致 |

## 6. 发布

- Python：`anycon` 纯 Python 包依赖 `anycon-crypto`（maturin abi3 wheel），`requires-python >= 3.12`。**v0.1 没有 Python 代码**：`sdk/python/` 里只有一个 `README.md` 和一个 `pyproject.toml` 占位（声明包名、版本和「推迟」状态），实现和类型生成在 v0.1.x，见 [roadmap](../roadmap.md)。本文的 Python 代码块是 API 设计，不是现有功能
- TS：`@anycon/protocol`、`@anycon/sdk`，Node ≥ 20，bun 和 Node 两个运行时都跑测试。**v0.1 只发 ESM**，CJS 后补
- TS SDK 的版本号和 `anycon` 相同，和 hub 的版本号无关；兼容范围见 [protocol.md § 9](../protocol.md#9-版本与兼容)

## 规则同步范围

TS SDK 的 `node.rules.add({ text, sync?: "node" | "group" })` 和 `node.rules.update({ id, sync?: "node" | "group" })` 透传范围，只写当前连接的节点；SDK 不跨节点同步，也没有同组 outbox。缺省新建 node，项目规则和 pending 不能 group；agent 新建强制 pending / node。add 也接受 disabled / rejected，供调用方恢复期望状态。跨节点同步由 Web 完成，见 [daemon.md § 23.8](daemon.md#238-同组节点之间的同步)。

## 7. 平台集成

TypeScript 的 `node.integrations` 提供 `status()`、`inbox(params?)`、`accept(params)`、`ignore(id)`、`pause(id)` 和 `reply(params)`。调用前检查节点能力。回复使用原条目 ID 和用户确认的全文，重试同一请求沿用同一个 `request_id`。插件安装、交付凭据、开放入口和指定任意目标主动发送的本机方法不在 SDK 中。见[集成协议](../protocol.md#13-平台集成)。

用 `node.integrations.inbox({ pending_only: true })` 查询待处理的来信。如果响应中有 `next_cursor`，沿用筛选条件，将该值传给下一页的 `cursor`。每个节点分别翻页。
