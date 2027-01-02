# 协议

> 对应 v0.1。0.x 阶段每个 minor 版本都可能有不兼容的改动（§ 9）。`crates/protocol` 是唯一真源，本文是解释性说明。

## 1. 分层

协议分两层，分界线就是 hub 的可见性边界：

```
┌──────────────────────────────────────────────┐
│ 外层信封 (Envelope)              hub 可见     │
│   from · to · kind · seq · len               │
│ ┌──────────────────────────────────────────┐ │
│ │ Noise 加密 payload              hub 不可见 │ │
│ │   JSON-RPC 2.0 消息                       │ │
│ └──────────────────────────────────────────┘ │
└──────────────────────────────────────────────┘
```

- **外层**：hub 路由、排队、计数所需的最少信息
- **内层**：客户端和 daemon 之间的实际协议，JSON-RPC 2.0。dev server 预览走另一条 Noise 传输，内层是二进制的隧道帧（§ 11）

两层解耦的好处：内层协议随便改，hub 不需要发版；hub 代码里没有任何业务概念。

## 2. 传输

- 客户端和 daemon 都通过 WebSocket 连接 hub：`wss://<hub>/v1/ws`
- 连接建立后第一帧是设备认证（`control.auth`，带设备 token，由配对时 hub 签发，之后可以用 `rotate_token` 轮换，§ 8）；还没有身份的设备（首次配对的新客户端、第一次启动的 daemon）用空 token 的临时连接，只能做配对或账号内接入（§ 4.4）
- 之后每帧是一个外层信封，二进制帧，编码为 MessagePack（外层）；内层 payload 是 Noise 密文，解密并按内部标记解压后是 JSON
- hub 有空闲超时，长时间无帧主动断开；daemon 自动重连，对用户透明
- 心跳由 WebSocket ping/pong 承担，不占用信封

## 3. 外层信封

```
Envelope {
  from:  DeviceId        // 发送设备
  to:    DeviceId        // 目标设备
  kind:  Kind            // handshake | data | notify | control
  seq:   u64             // 发送方单调递增，用于去重和断点续传
  body:  bytes           // kind 决定含义，见下
}
```

| kind | body | hub 行为 |
|---|---|---|
| `handshake` | Noise 握手消息（接入时还有接入的前置消息和 CPace 份额，§ 4.4；预览隧道带版本和票据 id，§ 11.2） | 转发；配对期间按 `match_id` 撮合（hub 不知道短码），接入期间按 `enroll_id` |
| `data` | 带 1 字节框架头的 Noise 密文（Noise 明文是 1 字节压缩标记加消息体：`0x00` 后跟原始 JSON，`0x01` 后跟裸 DEFLATE / RFC 1951，无 zlib 或 gzip 头）：`0x00` 整条、`0x01` 分片（`msg_id / index / count`）、`0x02` 重置。单条 RPC 超过约 200 KiB 时分片，hub 只看到若干 `data` 信封；任何一片丢失即传输失步，接收方按重置处理、重新握手 | 转发；目标离线则回 `undeliverable`（或入队，若开启了队列）；超过 `ANYCON_MAX_ENVELOPE_BYTES` 回 `dropped { too_large }` |
| `notify` | `{ category: enum, session_id? }` 明文 + 可选密文详情 | 转发 + 按 category 触发 Web Push（收件设备离线时，[ADR-37](decisions.md#adr-37-web-push邮箱验证码登录和邮件通知)；daemon 只发 `category` + `session_id`，`detail` 为空——Transport 是有状态计数器，带外的密文详情会打乱数据流，要等有单独的封装密钥再做） |
| `control` | hub ↔ 设备的控制消息（见 §8） | hub 自己处理，不转发 |

`notify.category` 是外层**唯一一个有语义的明文字段**（另有一个不透明的 `session_id`），枚举值：`permission_requested` / `turn_finished` / `error` / `session_idle` / `follow_up`（标了「完成后提醒」的会话完成了，标记同时被 daemon 清掉），`twin_question`（Twin 提了问题）和 `flow_waiting`（流程运行在等人处理；两者都是清单项级通知，`session_id` 为 `todo_<todo_id>`，没有 `detail`），以及账号内接入的 `enroll_requested` / `security`（[ADR-36](decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)，这两类没有 `session_id`）。（离线、溢出等由 hub 自己发出的是 `control` 消息，见 §8。）

### 3.1 消息大小

各层限制，从外到内：

| 层 | 上限 | 说明 |
|---|---|---|
| hub：单个信封 | `ANYCON_MAX_ENVELOPE_BYTES`，默认 256 KiB（不能小于 `MAX_FRAGMENT + 信封头` ≈ 201 KiB，否则 hub 拒绝启动）；超过 `max(2 倍上限, 64 KiB)` 的帧在 WebSocket 层直接断开连接 | 防御性上限。超限的信封被丢弃，hub 回发送方 `dropped { seq, reason: too_large }`；收到它说明发送方没有分片，是 bug，要记日志 |
| hub：目标连接的发送缓冲 | 每连接 4 MiB（控制消息另有 64–256 KiB） | 满了不丢：hub 退回 `backpressure { to, seq }`，并**按 `(from, to)` 粘住**（见下）。持续 30 秒读不动的连接以 `4003` 断开 |
| hub：每连接入站速率 | 客户端连接默认 10 MiB / 分钟；daemon 连接默认 100 MiB / 分钟（它是所有客户端的汇聚点；`ANYCON_RATE_*_BYTES_PER_MIN` 可调） | 超限**也不丢**：和缓冲满一样退回 `backpressure { to, seq }`，另外每秒至多一条 `rate_limited { retry_after_ms }` 告诉发送方停多久。只有持续超限 10 秒以上才以 `1008` 断开 |
| 传输：一条 RPC 消息 | 分片 ≤ 200 KiB / 片，重组后密文 ≤ 16 MiB | 一条 JSON-RPC 消息加密后，超过一片就拆成 `msg_id / index / count` 的多个 `data` 信封，接收方收齐再解密（[ADR-30](decisions.md#adr-30-内层分片与大小上限)）。接收方严格按序：`index` 必须是期望的下一片且 `< count`，同一 `msg_id` 的 `count` 不能变 |
| crypto：解密解压后的消息 | ≤ 16 MiB（`MAX_OPENED`） | 对端不可信，压缩和未压缩消息都受此上限限制；解压过程中限制输出容量，拒绝损坏、截断和尾随字节 |
| daemon：响应内容 | `session.history` 一页编码后 ≤ 192 KiB；`tool_result.output` ≤ 64 KiB；`fs.read` 文本模式 ≤ 10 MiB，base64 模式一块 ≤ 512 KiB（原始字节，大文件用 `offset` 分块读）；`session.send` ≤ 1 MiB；`blob.put_chunk` / `blob.get` 一块 ≤ 512 KiB（base64 前） | daemon 主动控制，避免无意义的巨型消息，细节见 [spec/daemon.md § 7.9、§ 8.2](spec/daemon.md#79-历史分页) |

RPC 每条消息独立压缩，消息之间不共享字典。发送方按节点的 `[transport]` 设置尝试压缩，只在消息体变小时使用；接收方始终接受两种形式，与自己的压缩配置无关。客户端使用缓存的 `node.info.transport { compression, compress_min_bytes }`，新信息到达后替换；未知时默认 `true` / `1024`。配置热加载后，客户端下次刷新 `node.info` 才采用新值。Web / TS SDK 客户端的 `blob.put_chunk` 始终不压缩；daemon 的响应照常压缩。解密成功后的标记或解压错误也会消耗 nonce，必须丢弃传输并重新握手。此内层格式要求本次发布的 daemon 与客户端一起升级，不协商版本或回退。

分片是**传输层**行为，对 JSON-RPC 层透明。Noise 传输用隐式递增的 nonce，所以任何一片丢失都会让整条传输失步：解密失败 / 分片乱序时，daemon 丢弃该客户端的传输并发 RESET，客户端丢弃传输并重新 IK 握手。

**hub 的顺序保证（粘住规则）**：hub 对已配对的 `(from, to)` 之间的 `data` / `notify` 信封只有两种处理——转发，或退回 `backpressure { to, seq }`——**从不静默丢弃**（`too_large` / `not_paired` 是发送方的 bug，另算）。hub 为每对 `(发送连接, to)` 维护一个**被退回 `seq` 的有序集合**：集合为空时信封按正常规则转发或退回；集合非空时，只有 `seq` 等于集合最小值的信封才会被尝试转发（成功就从集合里去掉），其它任何 `seq` 一律退回并加入集合。集合有上限（4096 项），超过说明发送方不守规则，hub 以 `1008` 断开它。这样顺序保证不依赖发送方是否已经收齐回执：回执晚到、发送方先重发了后面的 `seq`，hub 也只会再退回一次，不会放行。`handshake` 信封不受粘住影响，而且**任一方向成功转发的 `handshake` 信封、任一端断开或吊销都会清掉这对设备的粘住状态**——传输被重置后发送方不会再重发旧传输的信封，不清就会永久卡住。因此只要发送方按下面的规则做，接收方不会看到乱序：

- 发送方保留最近发出的信封原文：**凡是可能还在路上、还没被 hub 处理的信封都不能丢**（实现上：最近 N 秒内发出的、以及最后一个已知被 hub 转发或退回的 `seq` 之后的一律保留；保留量超过上限（≥ 8 MiB，建议 16 MiB）时**暂停发送**，把上限当作在途窗口用，而不是逐出）。收到 `backpressure { seq }` 后**暂停**向该对端发送新东西，等 `retry_after_ms`（没有 `rate_limited` 时默认 100–300 ms 并随机抖动），然后把所有被退回的 `seq` **按升序原样重发**（不能重新加密），再继续发新的。重发期间又收到退回就再等一轮。被退回的 `seq` 已经不在保留缓冲里（发送方自己丢了）→ 用同一个 `seq` 发一帧 RESET 占位让 hub 解除粘住，然后丢弃该对端的传输、重新握手；属于**上一次**传输的退回（重新握手之前发出的）只占位、不再重置当前传输。
- `handshake` 信封被退回（目标缓冲满或超速）时，按 `retry_after_ms` 延后再原样重发同一条握手消息（发起方也可以重新发起握手），不要立即重发也不要重置。响应方（daemon）的握手回复只能原样重发：对端在等的就是这一条。
- **已知限制（v0.1）**：没有正向回执（「已转发到某 seq」），发送方只能按时间保守地保留在途信封，所以窗口填满后持续大流量的上限约为 窗口 / 保留时间（daemon：16 MiB / 10 s ≈ 1.6 MiB/s）；单次不超过窗口的传输不受影响。正向回执要改协议（[roadmap](roadmap.md)）。另外「旧会话的 RESET 占位帧」会被 hub 当普通信封转发到对端，对端在 ready 状态收到会多做一次重新握手（自愈、不丢数据）；让 RESET 帧能区分会话也留到 v0.1.x。
- `rate_limited { retry_after_ms }` 是**整条连接**（所有对端、含重发）暂停多久的提示，不单独对应某封信，发送方可以把它封顶在 30 s；`dropped` 不触发重发（见 § 8）。
- 发送大消息时不必等回执，但一次性往一个对端灌超过缓冲上限（4 MiB）一定会被退回一部分；发送方可以按 1–2 MiB 一批自行节流，减少往返。

## 4. 配对与握手

### 4.1 配对流程

```
daemon                      hub                        新客户端
  │ 本地生成短码 7K3P-Q2MX    │                            │
  │─ control.pair_begin ────►│                            │
  │   { match_id }           │  hub 只拿到 match_id        │
  │◄─ control.pair_registered│  TTL 5min                  │
  │                          │                            │
  │       (用户把短码输入新客户端，或打开 /pair#code=…)       │
  │                          │                            │
  │                          │◄─ control.pair_join ───────│
  │                          │   { match_id }             │
  │◄─ control.pair_matched ──│── control.pair_matched ───►│
  │                          │                            │
  │◄════ handshake 帧 (Noise XX + PSK, 3 条消息) ════════►│
  │                          │  hub 只转发                │
  │                          │                            │
  │─ control.pair_confirm ──►│◄─ control.pair_confirm ────│
  │                          │  hub 记录 A↔B 已配对        │
  │◄─ control.pair_done ─────│── control.pair_done ──────►│  签发设备 token / id
  │                          │                            │
  │══ data: pair.ack（Noise 密文，带双方正式 id）═════════►│  新客户端校验后才落盘
```

- 短码：大写字母数字，去掉易混淆字符（0/O、1/I/L）。**默认 16 位**，约 79 bit（`XXXX-XXXX-XXXX-XXXX`）：`anycon pair`、链接、二维码、`--json` 都是它；`anycon pair --short` / `node.pair_begin { long: false }` 生成 8 位，约 40 bit（`XXXX-XXXX`），只适合在自建 hub 上手输，CLI 在 hub 不是本机 / 私网地址时会警告
- **短码由 daemon 本地生成，永远不发给 hub**。两端各自做一次 `Argon2id(password = 规范化短码, salt = "anycon-pair-v2", m = 64 MiB, t = 3, p = 1, out = 64)`：前 8 字节的 hex 是 `match_id`（发给 hub 撮合），后 32 字节是 PSK（`anycon_crypto::derive_pair_secrets`，wasm `derivePairSecrets`；本机约 0.1–0.3 s，浏览器约 0.1–1 s）。hub 不记录 match_id
- 链接形式 `${hub}/pair#code=<短码>`：短码在 URL fragment 里，浏览器不会把它发给 hub。Web 端未登录时的跳转也不能把它放进 query（只能放 fragment 或 `sessionStorage`），否则刷新一次就进了 hub 和反代的访问日志。`${hub}` 是 daemon 配置里的 `hub.url`，不是 hub 自己认为的地址
- 残余风险：`match_id` 是短码的确定函数，拿到它的 hub 可以**离线**穷举短码，猜中就能派生 PSK、对这次配对做完整的中间人（`pair.ack` 挡不住：它用的就是那把 PSK）。Argon2id 让每次猜测都要 64 MiB 内存和约 0.1 s，8 位短码的全空间约 2^40 次，一张 GPU 量级要数年，但对不信任的 hub 仍不该用 8 位；16 位（2^79）不可行。盐是全局常量，所以理论上可以为 8 位码预计算一张表，代价同上。彻底解决要换 PAKE（[ADR-29](decisions.md#adr-29-短码不经过-hub)）：§ 4.4 的接入码用 CPace，之后由它取代 8 位短码
- Noise 模式：`Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s`。XX 带内交换静态公钥；psk3 在第三条消息混入 PSK，hub 没有短码就无法完成握手，也就无法做中间人（上一条说的穷举除外）。被动窃听者拿不到临时密钥，不能用握手记录离线验证短码的猜测。注意 PSK 到第 3 条才混入，所以 initiator 写完第 3 条并不代表对端真的持有 PSK，这就是 `pair.ack` 存在的原因
- 握手载荷：第 2 条（daemon → 新设备）带 JSON `{ "name": <节点名>, "version": <daemon 版本> }`，**这一条不受 PSK 保护**，只能当提示用，认证过的节点名以 `pair.ack` 为准；第 3 条（新设备 → daemon，已受 PSK 保护）带新设备的 `ClientInfo` JSON `{ name, kind, platform, version, origin? }`，daemon 据此记录设备名和种类。`kind` 是 `daemon | web | cli | sdk | twin | mirror`（`twin` 是另一个节点的 Twin，[spec/daemon.md § 27](spec/daemon.md#27-twin-连接)；`mirror` 是另一个节点的镜像设备，[spec/daemon.md § 29](spec/daemon.md#29-镜像)；不认识的种类解析成 `unknown`，daemon 按 `web` 记、hub 在认证时拒绝）；**种类要和短码对得上**：`node.pair_begin` 的短码不接受 `twin` 和 `mirror`，`node.twin_link_code` 的短码只接受 `twin`，`node.mirror_link_code` 的短码只接受 `mirror`，不对就作废这次配对、不发 `pair_confirm`（失败原因 `twin_not_allowed` / `mirror_not_allowed`，见 `local.pair_outcome`）第 1 条和 IK 重连的两条载荷为空
- 握手成功后 daemon 立刻记下对方静态公钥和 `ClientInfo`；**新客户端要等 `pair_done` 之后、经新传输收到 daemon 的 `pair.ack`（`PairAck { node_id, peer_id, name, version, fingerprint }`：daemon 正式 id、hub 告知 daemon 的自己的正式 id、节点名、版本、daemon 静态公钥指纹），校验 `peer_id` 等于自己的正式 id、`node_id` 等于 `pair_done.peer`、`fingerprint` 等于握手得到的静态公钥的指纹之后才落盘**。hub 伪造 `pair_done` 无法伪造 `pair.ack`，因为后者在 PSK 绑定的 Noise 传输里。30 秒内没收到 → 配对失败、不落盘；本地已有同 id 但公钥不同的节点 → 失败并提示，不覆盖
- 配对也可以从任一已配对客户端发起（它通过加密通道让 daemon 执行 `pair_begin`）
- **daemon 的首次身份**：daemon 第一次连 hub 时还没有设备 token，以 `kind = daemon` 的临时连接发 `pair_begin`；第一次配对完成时 hub 在 `pair_done` 里同时给 daemon 签发 `device_id` 和 `device_token`，账号归入 joiner 所在账号（浏览器的登录 cookie）。两边都没有账号则 `pair_failed { forbidden }`
- `pair_done` 之后同一条连接原地升级为正式设备，`from` 必须换成新 id；紧接着双方各收到一条 `peer_online`，客户端据此发起 IK 握手

### 4.2 重连握手

已配对的双方用 `Noise_IK_25519_ChaChaPoly_BLAKE2s`：发起方已知对方静态公钥，一个往返建立会话，每次重连重新握手。

- 客户端是 initiator，daemon 是 responder。客户端在 `auth_ok.peers_online` 里看到某台 daemon、以及之后每收到一条它的 `peer_online` 时，都丢掉对这台 daemon 的旧 Transport 重新握手
- 同一设备断开后立即重连，hub 保证在线对端先收到旧连接的 `peer_offline`，再收到新连接的 `peer_online`
- 同一设备的新连接顶掉旧连接时，hub 只发 `peer_online`，不先发 `peer_offline`——所以收到 `peer_online` 时不能假设之前收到过下线通知
- daemon 用配对时记下的公钥创建 responder：对方的静态公钥对不上，握手直接忽略并记日志
- 收到 `peer_offline` 或和 hub 断线，丢掉对应的 Transport

### 4.3 多 daemon

客户端对每台 daemon 维护独立的 Noise 会话。

### 4.4 账号内接入

[ADR-36](decisions.md#adr-36-账号内接入账号负责路由daemon-负责开门)。新设备已经登录账号，要接入同一账号下的一台 daemon 时用，不需要事先拿到短码。hub 按「账号 + 节点 id」撮合，不按 `match_id`；握手的后半段和 § 4.1 完全相同（XXpsk3、`pair_confirm`、`pair_done`、`pair.ack`），只差 PSK 的来源。

```
新设备 N                     hub                          daemon D
  │─ control.enroll_begin ──►│  N 登录的账号拥有 D？           │
  │   { node }               │  D 在线？限速                  │
  │◄─ control.enroll_started │── control.enroll_request ────►│
  │   { enroll_id, node,      │   { enroll_id, peer,           │
  │     expires_at_ms }       │     expires_at_ms }           │
  │                          │                               │
  │══ handshake: EnrollHello { method, nonce, hint } ════════►│
  │◄═ handshake: EnrollReply { status, nonce, salt?, cpace? } ═│  wait_approval：等已配对设备
  │                          │                               │  批准后再发一条 ready
  │══ handshake: CPace 份额（code / password）═══════════════►│
  │◄════ handshake: Noise XXpsk3（N 是 initiator）═══════════►│  PSK = CPace 输出 / 扫码密钥
  │                          │                               │
  │─ control.pair_confirm ──►│◄────── control.pair_confirm ──│
  │◄─ control.pair_done ─────│── control.pair_done ─────────►│
  │◄══════════ data: pair.ack（同 § 4.1）═════════════════════│  N 校验后才落盘
```

- **谁能发起**：N 是本账号的正式设备，或升级请求带本账号登录态的临时连接（Web 是 cookie；CLI 是 `anycon connect` 里临时登录拿到的会话）。没有账号 → `enroll_failed { forbidden }`；`node` 不是本账号未吊销的 daemon → `not_found`；D 不在线 → `offline`
- **`EnrollHello`**（明文，hub 看得到也改得了）：`{ v: 1, method, nonce, hint }`。`method` 是 `scan`、`code`（带 `approval: bool`：`true` 请求批准，`false` 用已有的接入码）或 `password`；`nonce` 是 16 字节随机数；`hint` 是新设备自报的 `{ name, kind, platform }`，**只用于批准界面的提示**，认证过的 `ClientInfo` 仍以 XXpsk3 第 3 条为准
- **`EnrollReply`**（明文）：`{ status: wait_approval | ready | rejected, nonce?, reason?, retry_after_ms?, attempts_left?, salt?, cpace? }`。`rejected.reason`：`method_disabled`、`password_not_set`、`backoff`（带 `retry_after_ms`）、`locked`、`no_code`、`busy`（进行中的接入满 3 个，或已有一个口令尝试在进行）、`denied`、`wrong_secret`（码还有次数时带 `attempts_left`）、`expired`、`invalid`（帧格式或顺序不对）、`twin_not_allowed`（发起方自报 `kind = twin`：Twin 设备只能经 `node.twin_link_code` 的短码配对，接入码和节点口令不接受，[spec/daemon.md § 27.2](spec/daemon.md#272-建立和断开)；`hint.kind` 是 `DeviceKind`，新增了 `twin`，不认识的原因读作 `unknown`）、`mirror_not_allowed`（发起方自报 `kind = mirror`：镜像设备只能经 `node.mirror_link_code` 的短码配对，[spec/daemon.md § 29.2](spec/daemon.md#292-镜像连接)）
- **三种方法**：
  - `password`：D 回 `ready`，带节点盐和自己的 CPace 份额。N 用 `Argon2id(口令, 盐, m = 64 MiB, t = 3, p = 1, out = 32)` 作 CPace 的口令输入，回自己的份额。一个接入会话只试一次
  - `code`：`approval = true` 时 D 回 `wait_approval`，给所有在线的已配对设备发 `node.enroll_requested`，并发 `notify { category: enroll_requested }`；某台已配对设备 `node.enroll_approve` 拿到 6 位码后，D 再回 `ready` 带 CPace 份额。`approval = false` 时用 `node.enroll_code` 主动生成的码，没有就 `no_code`。CPace 的口令输入是 6 位码的 ASCII。同一接入会话里可以重发 `EnrollHello` 再试（每次换新 nonce，daemon 总是用最新那条 `hello` 的 nonce，等批准期间重发也一样），每个码合计最多 3 次，**收到 N 的 CPace 份额时才扣**：只发 `hello`、批准本身都不扣。等份额的阶段不计时，收到份额后到第 3 条限 60 秒（超时 D 回 `rejected { expired, attempts_left }`，还有次数时会话不结束）
  - `scan`：N 先生成 32 字节随机数 r，显示二维码 `anycon-enroll:1:<node_id>:<enroll_id>:<base32(r)>`（不是 URL）。D 回 `wait_approval`，不推送；已配对设备在 Web UI 里扫码后 `node.enroll_approve { enroll_id, secret: r }`，D 回 `ready`。PSK = `HKDF-BLAKE2s(r, info = "anycon-enroll-scan-v1" ‖ node_id)`，不跑 CPace
- **CPace**：按 draft-irtf-cfrg-cpace 的 ristretto255 + SHA-512 构造（对过草案附录 B.3 的测试向量），精确定义以 `anycon_crypto::enroll` 为准（另写客户端请直接用它的 wasm / Python 绑定）。会话标识 sid = N 的 `nonce` ‖ D 的 `nonce`（直接拼接，不用 hub 给的 `enroll_id`）；信道标识 CI = `lv_cat("anycon-enroll-v1", node_id, method)`（`lv_cat` 是每段前加 LEB128 长度）；生成元 = `from_uniform_bytes(SHA-512(lv_cat("CPaceRistretto255", PRS, 补零到 128 字节块, CI, sid)))`；ISK = `SHA-512(lv_cat("CPaceRistretto255_ISK", sid, K) ‖ lv_cat(Y_N, "") ‖ lv_cat(Y_D, ""))`。扫码 PSK 的 HKDF 不带盐（RFC 5869 的默认：32 字节零）。输出的 ISK 截成 32 字节当 XXpsk3 的 PSK（`anycon_crypto::enroll_*`，wasm / Python 同名）。N 填进 CI 的 node_id 来自账号的设备列表，hub 撒谎就握不上手
- **失败与计数**：XXpsk3 第 3 条在 D 那里校验失败，说明 PSK 不一致（码 / 口令错，或有中间人）。D 回 `rejected { wrong_secret }`，计一次失败；`password` 从 D 发出 CPace 份额起，没有以一条通过校验的第 3 条结束的都算失败。限额和锁定见 [spec/daemon.md § 15.1](spec/daemon.md#151-账号内接入)
- **结束**：成功后照 § 4.1 收尾；收尾阶段的失败（只有一边 `pair_confirm`、配额、写库出错）发的是 `enroll_failed`，不是 `pair_failed`，daemon 据此删掉暂存的设备。hub 侧的接入会话 5 分钟内没有走到 `pair_done` 就作废（`enroll_failed { timeout }`）；任一方可以 `enroll_cancel`（会话不存在 → `enroll_failed { not_found }`）；N 是临时连接时，临时连接最长 10 分钟的上限照旧
- **hub 看到什么**：谁在什么时候对哪台节点发起了接入、有没有完成。`handshake` 体不解析、不记录（`hint` 是明文，和配对第 2、3 条的载荷一样对待）；接入码、口令、r 都不经过 hub

## 5. 内层：JSON-RPC 2.0

内层是标准 JSON-RPC 2.0，三种语义：

- **request / response**：有 `id`，期待回复
- **notification**：无 `id`，单向推送。流式输出全部走 notification

方法名用 `域.动作` 命名。以下是 v0.1 的方法集合（草案）。

### 5.1 节点（daemon）

| 方法 | 方向 | 说明 |
|---|---|---|
| `node.info` | C→D | 可选的 `transport { compression, compress_min_bytes }` 表示当前 RPC 发送压缩设置（默认 `true` / `1024`，阈值使用时夹到 256–1048576）；`platform` 是 daemon 程序本身的系统和架构（编译时定的，如 `windows-x86_64`）；可选的 `os { name, version?, arch, daemon_arch? }` 是这台机器的操作系统和架构，daemon 启动时读一次，不起子进程：`name` 是给人看的系统名（如 `Windows 11 Pro`、`macOS 27.2`、`Ubuntu 26.04`），`version` 是版本号（如 `11 (26300)`），`arch` 是机器本身的 CPU 架构（用 Rust 的写法：`x86_64`、`aarch64`…），`daemon_arch` 只在 daemon 程序的架构和机器不同时出现（比如 Apple 芯片上用 Rosetta 跑 x86 版、Windows on ARM 上跑 x64 版）；读不到的字段省略，旧 daemon 没有 `os`。`os` 只在端到端的 `node.info` 里，不进连接 hub 时上报的设备信息；版本、能力、workspace 根（`workspace_root` 是主根；`workspace_roots: [{ path, primary, available }]` 列出所有根，主根在最前、额外根按配置顺序，`available = false` 是暂时用不了的根，ADR-45；它随盘的状态变化，盘拔掉、卡住时变成 `false`，挂回来自动变回 `true`，ADR-86；老 daemon 不给 `workspace_roots`，客户端当作只有主根）、已安装 adapter 列表；`capabilities.worktree` 为 true 时带 `worktree { default_mode, branch_prefix }`（节点配置 `[worktree]`，ADR-34）；`capabilities.blobs` 为 true 时带 `attachment_limits { max_bytes, max_per_message, max_message_bytes }`，`capabilities.file_attachments` 表示能收任意文件（§ 5.6，ADR-44）；`capabilities.todo` 表示支持清单（§ 5.8，旧 daemon 没有这个字段，按 false）；`capabilities.rules` 表示支持决策档案（§ 5.9，同样旧 daemon 按 false）；`capabilities.session_read_file` 表示支持 `session.read_file`（§ 5.4，旧 daemon 按 false）；`capabilities.judge_backends` 表示支持 `node.set_judge_backend` / `node.delete_judge_backend`，并且 `judge.backends[]` 带 `remote_editable`（另有给编辑表单预填的非机密字段：生效的时限 `timeout_ms`、`effort`（设了才有）、`max_output_tokens`（`api` 后端）；摘要里仍然没有地址、密钥和环境变量名）（`true` = 可以远程改 / 删；用环境变量里的密钥或回环 `http` 地址的后端是在机器上定义的，为 `false`；旧 daemon 都按 false，[spec/daemon.md § 25.1](spec/daemon.md#251-配置)）；`capabilities.preview_ports_admin` 表示支持 `preview.set_port_allowed`，`preview.ports` 认 `include_blocked`（旧 daemon 按 false）；`group` 是节点的分组名（`[hub] group`，去掉首尾空白；为空或旧 daemon 时不给，客户端按空处理，[spec/daemon.md § 21.7](spec/daemon.md#217-多个节点)）；`twin_accept_links` 是 `[twin] accept_links`：这个节点现在接受别的节点的 Twin 连接（旧 daemon 没有这个字段，读作 `false`，[spec/daemon.md § 27.2](spec/daemon.md#272-建立和断开)；对 `twin` 种类的设备，`node.info` 不含目录路径、判断后端和更新状态）；`mirror_checks` 是 `[mirror] checks`：这个节点现在替镜像设备执行检查（旧 daemon 没有，按 `false`）；`capabilities.mirror_checks` 表示支持这一组方法（§ 5.10），`capabilities.flow_remote_check` 表示运行可以把 `check` 步骤放到别的节点上（§ 5.11）；`capabilities.update`（旧节点缺省 false）表示支持安装状态和触发方法；`capabilities.update_check`（旧节点缺省 false）表示支持 `node.update_check`。普通设备可读 `update` 的 `managed_by`、`auto`、`remote`、`phase` 和可选的 `version`、`reason`、`last_rollback`，以及 `last_check_ms`（最近一次成功检查的时间，没成功过不给）和 `check_disabled`（节点现在没在检查，false 时不给；旧 daemon 两者都没有）。安装方式、阶段和原因的新取值由旧客户端按 `unknown` 显示；`update_available { latest, url, checked_at_ms }` 只在节点的更新检查知道有更新的正式版本时给（`latest` 是 `X.Y.Z`，`url` 总是 `https://github.com/anycon-ai/anycon/releases/tag/v<latest>`；检查关着、已是最新、旧 daemon 都不给，[spec/daemon.md § 24](spec/daemon.md#24-更新检查)，ADR-57）；`capabilities.direct`（旧节点缺省 false）表示支持本地直连（§ 12）；`direct { port }` 只在节点开启了直连（`[direct] enabled = true`）且监听着时给，试用窗口里不给；Twin 设备不收 `direct` |
| `node.update_check` | C→D | `{}` → `NodeUpdateChanged`（`{ update, update_available? }`）。让节点现在就向 anycon.ai 查一次新版本，效果和定期检查相同（更新 `update_available`、广播 `node.update_changed`、自动安装照常）。`capabilities.update_check`（旧 daemon 缺省 false）表示支持。节点关了更新检查（`update.check = false`、`ANYCON_UPDATE_CHECK=0`、开发构建）→ `forbidden`，`data.reason = check_disabled`，远程设备不能打开它；Twin 设备 → `forbidden`。任何检查（定期或手动）60 秒内不再请求，直接返回当前状态。请求失败 → `internal`，`data.reason = check_failed`。不记审计。可能要等到检查器的超时，daemon 不让它堵住同一客户端后面的请求（§ 7.3） |
| `node.update` | C→D | `{}` → `NodeUpdateStatus`。触发下载 `node.info.update_available` 所列的更高正式版，验证后等空闲安装。不另发版本检查。远程关闭、回滚过的版本或 Twin 设备 → `forbidden`，没有已知新版 → `not_found`，安装方式不支持 → `unsupported`，已有更新或正在回滚 → `busy`。状态 `rolling_back` 表示恢复尚未完成，安装方式 `root` 表示有效 UID 为 0 时自更新不可用。细分原因在 `data.reason`，接受的触发记审计 |
| `node.update_changed` | D→C | `{ update: NodeUpdateStatus, update_available? }`。检查结果、机器级开关或安装状态发生变化时通知。缺省的 `update_available` 清除旧提示。Twin 设备不接收 |
| `node.devices` | C→D | 已配对设备列表 |
| `node.revoke_device` | C→D | 吊销一台设备（daemon 删公钥，并通过 control 通知 hub 删路由） |
| `node.direct_open` | C→D | `capabilities.direct = true` 时可用；`{}` → `{ port, expires_at_ms? }`。开本地直连的回环监听（§ 12）：已经常开时直接返回当前端口（没有 `expires_at_ms`）；在试用窗口里返回同一个端口和窗口的截止时间（不延长）；否则从 18900 起依次绑定到 18909，绑好之后才返回，开一个 5 分钟的试用窗口。10 个端口都被占用 → `busy`（`data.reason = ports_in_use`）。Twin 设备 → `forbidden`。记审计 `direct.open` |
| `node.direct_close` | C→D | `capabilities.direct = true` 时可用；`{ trial_only? }` → `{}`。关掉本地直连：停止监听、以 `4010 direct_disabled` 关掉所有直连 WebSocket（那些设备回退到 hub）、`[direct] enabled` 写成 `false`。`trial_only: true` 只在还处于试用窗口时关，已经常开就是空操作（给探测失败的浏览器用，不会关掉别的浏览器正在用的直连）。本来就关着是成功的空操作。Twin 设备 → `forbidden`。真的关了才记审计 `direct.close` |
| `node.pair_begin` | C→D | `{ long? }` → `{ code, expires_at_ms, link }`：让 daemon 本地生成短码并向 hub 登记 `match_id`；`long` 缺省为 `true`，生成 16 位；`long = false` 生成 8 位（`anycon pair --short`，只适合自建 hub，ADR-29）。`link = ${hub}/pair#code=<code>`。错误：daemon 没连上 hub → `unsupported`；hub 拒绝登记（回 `pair_failed`）→ `busy` 且 `data.reason` 是 `quota`（账号今天的配对名额用完了，`multi`）或 `rate_limited`，`forbidden` 且 `data.reason = "forbidden"`（约定同 `blob.put_begin` 的 `busy` + `quota`）；hub 没有确认登记 → `internal`。登记之后的失败不在这里返回，见 [spec/daemon.md § 15](spec/daemon.md#15-连接与可靠性) 的 `local.pair_outcome` |
| `pair.ack` | D→C notification | `{ node_id, peer_id, name, version, fingerprint }`：配对握手完成、`pair_done` 之后 daemon 发给新客户端的第一条加密通知，见 §4.1 |
| `node.enroll_requested` | D→C notification | `{ enroll_id, method, hint, expires_at_ms }`：有设备请求批准接入（§ 4.4 的 `code`，`approval = true`；`scan` 不发），发给所有在线的已配对设备。`hint` 未经认证 |
| `node.enroll_list` | C→D | → `{ enrolls: [{ enroll_id, method?, approval, hint?, status: waiting_hello \| wait_approval \| ready, created_at_ms, expires_at_ms }] }`：进行中的接入会话，含还没收到 `hello` 的（`waiting_hello`）和 `scan` 的（节点设置里「待批准的接入请求」和扫码确认页用；打开页面或重连后拉一次，之后靠 `node.enroll_requested` / `node.enroll_resolved` 增量） |
| `node.enroll_approve` | C→D | `{ enroll_id, secret? }`：批准。`code` 请求返回 `{ code, expires_at_ms }`（6 位，只给批准的这一台）；`scan` 请求必须带 `secret`（二维码里的 r），返回 `{}`；非 `scan` 请求带了 `secret` → `invalid`。已被别的设备处理过 → `already_resolved` |
| `node.enroll_deny` | C→D | `{ enroll_id }`：拒绝，新设备收到 `rejected { denied }` |
| `node.enroll_resolved` | D→C notification | `{ enroll_id, result: approved \| denied \| completed \| failed \| expired, by_device? }`：对收到过 `hello` 的会话（含 `scan`）发给所有在线客户端，包括批准的那台自己，让别的设备收起批准卡片。本机 socket 的 `by_device` 是 `"local"` |
| `node.enroll_code` | C→D | `{}` → `{ code, expires_at_ms }`：「添加设备」时主动生成 6 位接入码，5 分钟内本账号任一 `code`（`approval = false`）接入可用；新的顶掉旧的 |
| `node.enroll_status` | C→D | → `{ approval, password: { set, state: enabled \| disabled \| locked, failures, retry_after_ms?, set_at_ms?, set_by?, trusted } }`（`set_by` 是设备 id，本机 CLI 设置的是 `"local"`；`trusted` = 口令是在节点本机设的，可以当主人确认，远程设的、没有口令、旧 daemon 都是 `false`，[spec/daemon.md § 15.1](spec/daemon.md#151-账号内接入)） |
| `node.set_enroll_password` | C→D | `{ password?, current_password? }`：设置 / 修改节点口令，`password` 省略 = 清除。少于 8 个字符 → `invalid`。经 hub 来的设备：节点已经有口令时，改 / 清除要带 `current_password`，没带 → `forbidden`（`data.field = "current_password"`，`data.reason = current_password_required`），错 → `owner_wrong_password`，连续错太多次 → `owner_backoff`（带 `data.retry_after_ms`）；节点还没有口令时可以直接设，设出来的口令 `trusted = false`。本机 socket 上的调用方（`anycon passwd`）不需要 `current_password`，设出来的口令 `trusted = true`，主人确认的失败计数清零；自报 `mcp` 的本机连接按远程处理。主人确认的失败计数和 `node.set_config` 共用（[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)） |
| `node.set_enroll_enabled` | C→D | `{ approval?, password? }`：启用 / 停用两类接入（写 `[enroll]` 配置）；口令被锁定后用 `password: true` 重新启用，解除锁定、口令接入的失败计数清零（主人确认的失败计数不清） |
| `node.security_event` | D→C notification | `{ kind: device_enrolled \| password_failures \| password_locked \| password_changed \| settings_changed \| twin_linked \| twin_unlinked \| direct_enabled \| direct_disabled, ts_ms, by_device?, device_id?, device_name?, method?, failures?, password_set? }`（平铺字段，按 `kind` 填其中几个；`twin_linked` / `twin_unlinked` 带 `device_id` / `device_name`（那台 Twin 设备）和 `by_device`；`direct_enabled` / `direct_disabled` 带 `by_device`（本地直连转为常开 / 被关掉，§ 12）；不认识的 `kind` 读作 `unknown`）：同时发 `notify { category: security }`，两者都不发给 `twin` 种类的设备 |
| `node.twin_link_code` | C→D | `{}` → `{ code, expires_ms }`：开一次只接受 `kind = twin` 的设备的短码配对（16 位，10 分钟，同一时间只有一个，再要一个作废旧的）。只由人调用：`twin` 设备和自报 `mcp` 的连接 → `forbidden`；`[twin] accept_links = false` → `forbidden`，`data.reason = "accept_links_off"`；没连上 hub → `unsupported`；节点在 hub 上还没有固定身份（从没和带账号的设备配过对）→ `invalid`，`data.reason = "not_paired"`（[spec/daemon.md § 27.2](spec/daemon.md#272-建立和断开)） |
| `node.stats` | C→D | 运行时长、连接状态、各状态会话数、磁盘占用 |
| `node.doctor` | C→D | 诊断检查项（同 `anycon doctor --json`） |
| `node.audit` | C→D | 本地审计日志 `{ since?, device?, limit }` |
| `node.set_agent_defaults` | C→D | `{ agent, model?, thinking?, mode?, options? }`：设置某 agent 在该节点上的默认模型 / 思考 / 权限模式。和 `session.create` 走同一套校验（含危险模式的 `forbidden`） |
| `node.get_config` | C→D | `{ extended? }`（整个参数可以省略）→ `{ items: [{ key, value, kind, editable, env_override, options?, min?, max? }], owner_confirm?: { status: ready \| unset \| untrusted, retry_after_ms? } }`：可以远程查看的配置项（一张白名单，[ADR-43](decisions.md#adr-43-远程修改节点配置白名单安全相关的只能收紧)，放宽规则见 [ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）。`value` 是当前生效值；`kind` 是 `bool` \| `int` \| `duration` \| `enum` \| `text` \| `list`（字符串数组，`max` 是条目数上限）；`editable` 是 `any` \| `tighten_only`（收紧不需要确认，放宽要节点口令，每个键自己判断什么算放宽）\| `local_only`（远程只能关掉，打开要在节点机器上 `anycon config set`；目前只有 `mirror.checks`，`extended = false` 时按 `tighten_only` 报）\| `no`；`env_override` 为真（被 `ANYCON_*` 环境变量覆盖）时一定是 `no`；`options` / `min` / `max` 是取值约束（`duration` 的 `min` / `max` 是毫秒）。`extended` 缺省 `false`：只返回已发布的客户端认识的项，去掉 `kind = list` 的项和 `kind` 不是 `bool` 的 `tighten_only` 项；`true` 返回全部。`owner_confirm` 是主人确认现在能不能用：`ready`（口令是本机设的；`retry_after_ms` 有值 = 正在退避）\| `unset`（没有口令）\| `untrusted`（口令是远程设的，要在本机 `anycon passwd` 一次）；旧 daemon 不给 = 不支持放宽。名单和每项的含义见 [spec/daemon.md § 3](spec/daemon.md#3-配置-configtoml) |
| `node.set_config` | C→D | `{ changes: [{ key, value }], password?, extended? }` → 同 `node.get_config` 的新结果（含 `owner_confirm`）：先校验全部改动，再确认主人，再写 `config.toml`、热加载、审计 `config.changed`。键不在白名单（`data.reason = not_editable`）、被环境变量覆盖（`env_override`）→ `forbidden`，`data.field` 是键；值的类型 / 范围 / 取值不对、键重复（`duplicate`）、`changes` 为空 → `invalid`（`data.reason` 是 `type` / `range` / `format` / `duplicate`）。校验在确认之前，所以这些错误优先。有放宽类的改动（`tighten_only` 的键往宽松方向改）时要带 `password`（节点口令），没通过 → `forbidden`，`data.field` 是第一个放宽的键，`data.reason` 是 `owner_required`（没带 `password`）\| `owner_password_unset`（节点没有口令）\| `owner_password_untrusted`（口令是远程设的）\| `owner_backoff`（连续输错太多次，`data.retry_after_ms`）\| `owner_wrong_password`。没有放宽类的改动时忽略 `password`。打开 `local_only` 的键 → `forbidden`，`data.reason = "local_only"`，带 `password` 也一样。任何一项出错都一项不写。`extended` 只决定返回的 `items` 是否全部（同 `node.get_config`），不限制能写哪些键 |
| `node.set_judge_backend` | C→D | `capabilities.judge_backends = true` 时可用；`{ name, kind: agent \| api, agent?, model?, timeout?, format?, base_url?, api_key?, max_output_tokens?, effort?, password? }` → `JudgeInfo`（同 `node.info.judge`）：新建或整体替换 `[judge.backends.<name>]`。`kind = agent` 要 `agent`，不要主人确认；`kind = api` 要 `format`、`model`，`base_url` 必须是 `https`，`password` 是主人确认。没有 `api_key_env`。`api_key` 新建时必填，替换时省略 = 沿用已存的密钥，但只有 `format` 和生效的 `base_url` 都没变才行，否则 `invalid`（`data.field = api_key`，`data.reason = key_required`）；密钥只写不读，任何结果、日志、审计、错误里都没有。`invalid`：名字不合法（1–40 个 `[A-Za-z0-9_-]`）、后端已满 20 个、字段和 `kind` 不搭配、取值不合法（`data.field` 是字段）。`forbidden`：`data.reason = local_backend`（同名后端是在机器上定义的）、`env_override`、主人确认没通过（`data.field = password`，`data.reason` 同 `node.set_config`）。自报 `mcp` 的连接和 Twin 设备 → `forbidden`。审计 `judge.backend_set`；规则见 [spec/daemon.md § 25.1](spec/daemon.md#251-配置)、[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认) |
| `node.delete_judge_backend` | C→D | `{ name }` → `JudgeInfo`：删除一个后端，并把指向它的 `judge.extract` / `triage` / `advisor` / `flow` 清空。不存在 → `not_found`；是在机器上定义的 → `forbidden`（`local_backend`）；被环境变量覆盖 → `forbidden`（`env_override`）。不要主人确认。审计 `judge.backend_deleted` |
| `node.logs` | C→D | `{ lines?, level? }` → `{ lines: [string], truncated }`：daemon 当前日志文件的尾部。`lines` 缺省 200、最多 1000；`level`（`trace` \| `debug` \| `info` \| `warn` \| `error`）是最低级别，缺省不过滤；每行最多 2 KiB；`lines` 旧的在前；`truncated` 表示还有更早的行。返回前过滤可能含会话文字的日志，Twin 校验警告可含有限的模型键名，见 [spec/daemon.md § 17](spec/daemon.md#17-诊断) |

### 5.1.1 Agent

| 方法 | 方向 | 说明 |
|---|---|---|
| `agent.list` | C→D | `{ refresh? }` → `[AgentInfo]`：本机每个 agent 的状态、版本、模型（含每个模型的思考等级）、斜杠命令、权限模式、其他选项、能力。结构见 [spec/daemon.md § 5.2](spec/daemon.md#52-agentinfo) |
| `agent.diagnose` | C→D | `{ id }` → 命令解析、PATH、版本、认证等诊断信息 |
| `agent.changed` | D→C notification | 探测结果变化 |
| `agent.usage` | C→D | `capabilities.agent_usage = true` 时可用；`{ refresh? }` → `{ agents: [{ id, limits, updated_at_ms }] }`：各 agent 登录账号此刻的用量窗口，`limits` 的形状同 `turn_done.usage.limits`（§ 6）。马上回 daemon 手里有的，旧了在后台重读，读到新的推 `agent.usage_changed`；`refresh = true` 要求重读（仍有最短间隔）。没读到过、读不了的 agent 不在里面；`limits` 为空 = 这个账号没有用量窗口（如 API key 登录）。规则见 [spec/daemon.md § 5.8](spec/daemon.md#58-账号用量) |
| `agent.usage_changed` | D→C notification | 用量变了：形状同 `agent.usage` 的应答，是全部 agent 的新状态，整份替换 |

### 5.2 Workspace

碰项目或临时会话目录的方法（这一节、§ 5.3、会话的 `create` / `send` / `git_status` 等）在目录所在的盘没有响应时返回 `busy`，`data.reason = "disk_not_responding"`；按名字找的项目在一个暂时不可用的根里时返回 `not_found`，`data.reason = "root_unavailable"`；操作系统不让 daemon 读那个目录或文件时返回 `forbidden`，`data.reason = "permission_denied"`（[spec/daemon.md § 10.2](spec/daemon.md#102-盘掉线和无响应)）。

| 方法 | 方向 | 说明 |
|---|---|---|
| `workspace.list` | C→D | 项目列表 + 推导的元数据。`root` 是主根。每项带 `kind`（`folder` 某个 workspace 根下的文件夹 / `linked` 关联的本机目录）；文件夹项目带 `root`（所在的根，等于 `node.info.workspace_roots` 里的某个 `path`），关联项目没有；项目名在所有根之间唯一（同名时 关联项目 > 主根 > 额外根）；关联目录不在了时 `missing: true`；`git.worktree_ready` 表示能给会话开 worktree（项目目录是仓库顶层且有提交）；`git_pending: true` 表示 git 元数据还在算（`git` 为空不代表不是 git 项目），算完之后发 `workspace.changed { updated }` |
| `workspace.create` | C→D | 新建空项目 `{ name, git_init, root? }`。`root`：建在哪个根下，必须是 `node.info.workspace_roots` 里某一项的 `path`，缺省主根；不在列表里 `invalid`，在列表里但不可用 `not_found`；重名（任何一个根或关联项目里的）`exists` |
| `workspace.clone` | C→D | 克隆 `{ url, name?, root? }`，返回 job id；`root` 同 `workspace.create` |
| `workspace.link` | C→D | 把本机已有目录关联为项目 `{ path, name? }` → `Project`。`path` 是绝对路径或 `~/…`，必须在 daemon 的 `workspace.link_roots` 之内，并且过 ADR-33 的规则（隐藏目录、内置拒绝表、数据目录 / 文件系统根）；越界或被规则拒绝 `forbidden`，在 workspace 根里 `invalid`，重名或已关联 `exists`，不存在 / 不是目录 `not_found` |
| `workspace.unlink` | C→D | `{ name }`：解除关联，不动目录；对根目录下的项目返回 `invalid`；有运行中的会话返回 `busy` |
| `workspace.browse` | C→D | `{ path?, show_hidden? }` → `{ path, parent?, roots, linkable, project?, blocked?, entries: [{ name, path, git?, project?, linkable, blocked? }], truncated? }`（`git` / `truncated` 为 false 时省略；`blocked` 是不能关联的原因 `hidden` / `sensitive` / `workspace` / `data_dir` / `filesystem_root`）：给关联选择器列 `link_roots` 之内的子目录（只有目录名）；拒绝表和数据目录里面不能列（`forbidden`） |
| `workspace.branches` | C→D | `{ project }` → `{ current?, default_base, local, remote, truncated? }`：新建会话选 base 用。`default_base` 是当前分支的上游（有的话）或当前分支；不列 anycon 自己的 `<branch_prefix>/…` 分支；非 git 项目 `invalid` |
| `workspace.worktrees` | C→D | `{ project? }` → `{ worktrees: [WorktreeInfo] }`：anycon 建的全部 worktree（含已保留的、会话已删除的），带状态、未提交文件数、自己的提交数、磁盘占用 |
| `workspace.remove_worktree` | C→D | `{ id, force?, delete_branch? }`：删掉一个 worktree。所属会话没归档、或者还有 turn / agent 进程 → `busy`；有未提交改动而没 `force` → `invalid`（`data.reason = "uncommitted_changes"`） |
| `workspace.rename` | C→D | `{ from, to }`。关联项目只改名字，不动目录；文件夹项目只在它所在的根内改名；项目里有 anycon 的 worktree 时改名后跑 `git worktree repair` |
| `workspace.trash` | C→D | 移到项目所在根的 `.trash/`，先收掉项目里空闲的 agent 进程。关联项目返回 `invalid`（用 `workspace.unlink`）；项目还在用 → `busy`，`data.reason` 是 `sessions_running`（有会话在工作）、`worktree_sessions`（有没归档的 worktree 会话）或 `flow_run`（有没结束的流程运行） |
| `workspace.trash_list` / `restore` / `purge` | C→D | 回收站：每个根各有一个，`trash_list` 汇总所有可用根，每项带 `root`；`restore { id }` 回到原来的根；`purge` 和自动清理覆盖所有根；id 在所有根之间唯一 |
| `job.cancel` | C→D | 取消长任务 |
| `workspace.changed` | D→C notification | 项目增删改名事件（含关联 / 解除关联）；`updated` 列出元数据（`git`）有了或变了、或者同名项目换了落脚的目录（多个根时，高优先级的根里的同名文件夹没了、露出另一个根里的）的项目，比如 daemon 重启后冷缓存里第一次算完——只当作「重新 `workspace.list`」的信号，里面的名字可能已经被改名或删除 |
| `job.progress` | D→C notification | 长任务进度 `{ job_id, stage, percent?, log_line? }` |
| `job.done` | D→C notification | `{ job_id, ok, error? }` |

### 5.3 文件（只读浏览）

| 方法 | 方向 | 说明 |
|---|---|---|
| `fs.list` | C→D | 列目录。`path` 是 `<项目名>/<项目内相对路径>`：第一段是关联项目时相对那个目录解析，否则相对这个项目所在的 workspace 根（第一段不是任何项目名时相对主根）；canonicalize 后都不能走出所在的项目 / 根目录 |
| `fs.read` | C→D | `{ path, max_bytes?, encoding?, offset? }` → `{ text, binary, truncated, bytes, data_base64?, offset? }`。`bytes` 是文件总长，`truncated` 是「读到的这一段**之后**还有内容」。`encoding` 缺省 / `"text"`：读文件开头的 `max_bytes` 个**原始字节**（默认 1 MiB，上限 10 MiB），UTF-8 文本放 `text`，二进制文件不返回内容（`binary = true`）；`offset > 0` 是 `invalid`（从中间读起会落在半个字符上）。`"base64"`：从 `offset`（缺省 0）起读，原始字节（文本、二进制一样）做标准 base64 放 `data_base64`，`text` 为空，并回显 `offset`。**一次最多一块（512 KiB 原始字节，和 `blob.get` 一样）**：`max_bytes` 缺省就是一块，更大的按一块算（不报错），`0` 只回大小；大文件由客户端自己用 `offset` 一块一块读，每一块的 `bytes` 都是总长，变了说明文件在读的过程中被改写。`offset` 在文件末尾或之后不是错误：回空的 `data_base64`、`truncated = false`。`binary` 在 base64 模式按**这一块**判断，只有 `offset = 0` 那块说明整个文件。不认识 `offset` 的旧 daemon 会忽略它、回应里没有 `offset` 字段，客户端据此知道分块读不能用。分块是因为设备到 daemon 只有一条有序的传输（见 § 3.1 的粘住规则和 [ADR-35](decisions.md#adr-35-图片附件经-blob-通道传到-daemon消息只带引用) 的「上传让路」）：一个十几 MiB 的响应会让会话事件、审批请求、「停止」的回复都排在它后面。未知的 `encoding` 是 `invalid`。响应超过一片时由传输层分片（§3.1）。要把文件交给 agent 用 blob 通道（§ 5.6） |

### 5.4 会话

| 方法 | 方向 | 说明 |
|---|---|---|
| `session.list` | C→D | `{ project?, include_archived?, limit? }` → `{ sessions: [SessionSummary] }`，会话列表 + 状态。客户端应传 `limit` |
| `session.get` | C→D | `{ session_id }` → `SessionSummary` |
| `session.create` | C→D | `{ project?, agent, prompt?, message_id?, attachments?, settings?, workspace?, origin_session? }`；带 `prompt` 或 `attachments` 时创建后立刻发第一条消息（`message_id` 必填，附件规则同 `session.send`，§ 5.6）；`project` 为空则是 scratch 会话。`settings` 结构见 [spec/daemon.md § 6.1](spec/daemon.md#61-sessionsettings)：`model`、`thinking`、`mode`、`options`、`env` 等。`workspace` 缺省是 `{ mode: "local" }`；`{ mode: "worktree", base?, branch? }` 让 daemon 新建 worktree 和分支（[spec/daemon.md § 10.1](spec/daemon.md#101-每会话-worktree)）：返回时 `worktree.state = creating`，建好之后才拉起 agent，失败时会话进入 `error`。项目不是 `worktree_ready` → `invalid`（`data.reason = "not_worktree_ready"`），分支已存在 → `exists`，`base` 解析不了 → `invalid`（`data.reason = "bad_base"`）。`origin_session` 是发起这次创建的会话 id（agent 在自己的会话里开新会话时带上，[ADR-73](decisions.md#adr-73-子会话记下创建它的会话左栏挂一层)）：本节点有这个会话时记进新会话的 `SessionSummary.origin_session`（可选字段，之后不变，那个会话删除后原样留着），没有就丢掉、照常创建，不报错；没有这个字段的旧 daemon 忽略它。它是调用方自报的归属标注，不影响新会话的行为和权限 |
| `session.fork` | C→D | `{ session_id, workspace?, prompt?, message_id?, attachments?, settings?, clear?, at_turn? }` → `SessionSummary`。第一条消息和 `session.create` 一致。工作位置缺省随来源，`settings` 和 `clear` 沿用 `session.set_settings` 的增量覆盖与清除规则。仅在 `node.info.capabilities.session_fork` 和对应 `AgentInfo.capabilities.fork` 支持时可用；`invalid` 的原因包括 `busy`、`no_agent_session`、`source_branch_missing`、`scratch_copy_failed`。新会话的 `forked_from: { session_id, seq }` 指向源历史（含该 seq），可通过 `session.history { before_seq: seq + 1 }` 读取。新会话不继承来源会话的 `origin_session`。`at_turn`（`capabilities.session_fork_at_turn`）从源会话那一轮（`turn_done.turn_id`）结束时的对话分叉，`forked_from.seq` 是那一轮 `turn_done` 的 seq，只固定对话、不回退文件；没有分叉点是 `no_fork_point`，那一轮已回退是 `already_rewound`。详见 [spec/daemon.md § 7.8](spec/daemon.md#从会话末尾分叉) 和 [「从某一轮结束时分叉」](spec/daemon.md#从某一轮结束时分叉) |
| `session.fork_check` | C→D | `{ session_id, at_turn? }` → `{ available, reason? }`。只读，`session.fork` 提交时重新校验。`reason`：`busy`、`unsupported`、`no_agent_session`、`no_fork_point`、`already_rewound`，之后可能多出新的值。`capabilities.session_fork_at_turn` 为 true 时可用 |
| `session.import_list` | C→D | `{ project, agent, cursor?, limit? }` → `{ sessions, next_cursor? }`。每项为 `{ agent_session_id, title?, preview?, updated_ms, created_ms?, imported_session_id? }`。只列 cwd 解析到项目目录本身的原生会话，每页按更新时间降序。按 `next_cursor` 继续翻页，可能有空页。查询失败返回 `agent_unavailable`。 |
| `session.import` | C→D | `{ project, agent, agent_session_id, copy?, settings? }` → `SessionSummary`。daemon 验证原生 id 属于该项目和 agent。查无匹配返回 `not_found`，查询失败返回 `agent_unavailable`。默认接管，已有占用回 `invalid`，带 `data.reason = "already_imported"`、`data.session_id`。副本在首次发送时分叉。摘要含 `imported_from: { agent_session_id, copy, at_ms }`，事件从零开始。节点声明 `session_import`、agent 声明 `import`，副本另需 `fork`。两种 RPC 都拒绝 Twin 设备。见 [daemon.md § 7.8](spec/daemon.md#从终端导入)。 |
| `session.send` | C→D | 发送用户输入 `{ session_id, message_id, content, attachments? }`；`message_id` 由客户端生成，用于幂等重发（同一个 `message_id` 配不同的内容或附件 → `invalid`）。`attachments` 是 `blob.put_end` 的结果（§ 5.6），带附件时 `content` 可以为空。**没有单独的 resume 方法**：会话的 agent 进程已退出（空闲超时、daemon 重启、`interrupted`）时，`send` 会自动 resume（adapter 支持才行；不支持的会话转为 `ended`），`session.restart` 是显式重启。已归档的会话返回 `invalid`（`data.reason = "archived"`），先 `unarchive` |
| `session.cancel` | C→D | 中断当前 turn；没有 turn 时清空等待发送的消息（关联项目目录变了期间留在队列里的） |
| `session.allow_account_switch` | C→D | `{ session_id }` → `{}`。人确认：下一次续接可以把这段对话交给 agent 现在登录的账号（`error` 的 `account_switch_required`，[daemon.md § 7.4](spec/daemon.md#74-resume)）。只对下一次拉起 agent 进程有效，不落库。agent 进程还在时 → `invalid`（`data.reason = "agent_running"`）；自报 `mcp` 的连接 → `forbidden`，拒绝 Twin 设备 |
| `session.task_stop` | C→D | `{ session_id, task_id }` → `{}`。停下一个后台任务（`task` 事件的 `id`），当前 turn 和别的任务不受影响；结局以之后的 `task` 事件为准。`AgentInfo.capabilities.task_control` 为 true 时可用，否则 `unsupported`；任务不认识、已经结束或 agent 进程不在了 → `not_found`（`data.reason = "task"`）。拒绝 Twin 设备 |
| `session.task_output` | C→D | `{ session_id, task_id }` → `{ output, total_bytes, truncated }`。读一个后台命令现在的输出，只有结尾一段（Claude Code 是最后 8 KiB），原样带着终端控制序列；任务刚结束时也能读，agent 进程退出之后不能。可用条件和错误同 `session.task_stop`；没有输出可读的任务（子 agent、workflow）→ `unsupported`。拒绝 Twin 设备 |
| `session.set_settings` | C→D | `{ session_id, settings, clear? }`：`settings` 是增量（缺省 / `null` 的字段保持，`options` 里值为 `null` 表示删键），`clear` 列出要恢复为未设置的字段（`model` `thinking` `mode` `env` `system_prompt_append` `max_turns` `max_budget_usd`），在合并之后生效；turn 进行中返回 `busy`；成功后发 `settings_changed` 事件，结果带生效后的完整设置 |
| `session.watch` / `session.unwatch` | C→D | 订阅 / 退订该会话的 `session.event`。未 watch 的会话只收列表级 `session.changed` |
| `session.history` | C→D | `{ session_id, after_seq?, limit?, before_seq? }` → `{ events, has_more }`。`after_seq` 拉增量；`before_seq` 向上翻页（返回 seq 小于它的最近 `limit` 条）；`limit` 默认 200、上限 1000。**一页还受字节上限约束**：编码后超过 192 KiB 就在这里截断并置 `has_more = true`（单个事件本身超限也单独成页），客户端按返回的最后一个 seq 继续拉 |
| `session.event` | D→C notification | 会话事件流，见 §6。只发给 watcher |
| `session.changed` | D→C notification | `{ session_id, title, status, archived, follow_up, follow_up_fired?, read_seq, pending_permissions, background_tasks, updated_at_ms, last_seq, deleted, worktree? }`，发给所有在线客户端；`deleted = true` 表示会话已被删除；`worktree` 带 worktree 的当前状态；`follow_up_fired` 缺省 = false 且为 false 时不序列化，只有 daemon 因为发了 `follow_up` 通知而消费标记（`follow_up` 已清成 false）的那一条带 true，是给客户端的一次性事件信号，不进会话摘要；`background_tasks` 是 agent 进程里还在跑的后台任务数（缺省 = 0，和 `SessionSummary` 的同名字段一样只反映 daemon 内存里的当前状态，见 [daemon.md § 7.3](spec/daemon.md#73-进程保活与-idle_timeout)） |
| `session.rename` / `archive` / `unarchive` / `delete` / `restart` | C→D | 见 [spec/daemon.md § 7.8](spec/daemon.md#78-归档删除重启)。`archive` 的参数是 `{ session_id, worktree? }`（会话 queued / starting / running / waiting_permission 时返回 `busy`），`delete` 是 `{ session_id, worktree?, delete_branch? }`；`worktree` 取 `auto`（缺省）/ `keep` / `remove`，只带 `session_id` 的旧请求照旧合法 |
| `session.set_marks` / `mark_read` | C→D | `set_marks { session_id, follow_up? }` 局部更新用户标注（「完成后提醒」）；`mark_read { session_id, seq }` 把已读水位推到 `seq`（只增不减，不超过 `last_seq`）。两者都不改 `updated_at_ms`，变化经 `session.changed`（带 `follow_up`、`read_seq`）发给所有在线客户端。见 [spec/daemon.md § 7.8](spec/daemon.md#78-归档删除重启) |
| `session.git_status` | C→D | `{ session_id, include_pr? }` → `SessionGitStatus`：分支、HEAD、（worktree 会话）base / ahead / behind、未提交和冲突的文件数、是否在合并、上游和未推送数；`include_pr` 时用 `gh pr view` 查 PR（拿不到时 `pr_error`）。会话不在 git 仓库里 → `invalid`（`data.reason = "not_git"`） |
| `session.diff` | C→D | `{ session_id, against?, path? }` → `{ from_sha, files, truncated }`：只读。`against = base`（缺省，只有 worktree 会话）从 merge-base 到工作区，`uncommitted` 从 HEAD 到工作区；都含未跟踪的文件。不带 `path` 只给文件列表和行数（≤ 1000 个文件），带 `path` 只给那一个文件和它的 unified diff（≤ 256 KiB） |
| `session.sync_base` | C→D | `{ session_id, abort? }` → `{ outcome, commits, conflicts }`：把 base 合并进 worktree 分支（远端跟踪分支先 fetch）。turn 在跑 → `busy`；有未提交改动 → `invalid`（`data.reason = "uncommitted_changes"`）；上次合并还停在冲突里 → `invalid`（`merge_in_progress`，用 `abort` 或让 agent 解决）；fetch / merge 本身失败 → `internal`（`data.reason = "fetch_failed"` / `"git_failed"`，消息里带 git 的输出尾部） |
| `session.read_file` | C→D | `{ session_id, tool_call_id, encoding?, max_bytes?, offset? }` → `FsReadResult`（§ 5.3）：读会话里一次「读文件」调用（`tool_call.category = file_read`）读的那个文件**现在的内容**，Web 在那一行下面显示 agent 读过的图片用它。客户端只给调用的 id，路径由 daemon 从自己存的事件里取（`detail.path`，没有就取参数里的 `file_path` / `path` / `notebook_path`；相对路径按会话现在的工作目录解析），所以不受 workspace 根目录的限制，但只能读到 agent 在这个会话里已经读过的文件：调用不存在（或不是这个会话的）→ `not_found`；不是读文件 → `invalid`（`data.reason = "not_file_read"`）；还没有结果、或结果是失败（例如审批被拒）→ `invalid`（`not_read`）；文件已经不在 → `not_found`。`encoding`、`max_bytes`、`offset` 的语义和分块规则同 `fs.read`；`base64` 只给 PNG / JPEG / GIF / WebP（**每一块**都按文件头判断），别的 → `invalid`（`unsupported_type`）；文本模式对二进制文件不返回内容（`binary = true`）。进审计（`target` 是读的路径，同一设备同一文件的分块读 5 分钟内只记一次）。Twin 设备不能调。节点支持时 `node.info` 的 `capabilities.session_read_file` 为 true |
| `session.search` | C→D | `{ query, project?, limit? }` → `{ hits: [SearchHit] }`：在 daemon 本地的 FTS5 索引（用户消息和 assistant 文字，不含工具输出和思考）里搜，不分页；`limit` 默认 20、上限 200，`query` 为空（只有空白）→ `invalid`。`query` 按空白切成词，每个词按前缀匹配、都要出现在同一段文字里，按相关度排序；没有命中时退回把整个 `query` 当子串找（`LIKE`，大小写不敏感只对 ASCII，不排序），中日韩这类没有空格分词的文字靠它。`SearchHit = { session_id, seq, title, snippet, ts_ms }`：`seq` 是命中那段文字开始处的事件 seq（用户消息是 `user_message` 的 seq，assistant 文字是那一段第一个 `text_delta` 的 seq；长文字每 32 KiB 切一段索引，同一条回复可以有几个 seq），客户端据此用 `session.history` 加载并定位；`title` 是会话当前的标题；`ts_ms` 是这段文字写入索引的时间。**`snippet` 的约定**：除了包住命中词的字面 `<mark>` / `</mark>`，里面没有 HTML——会话文字里原有的 `<` `>` `&` 已转义成 `&lt;` `&gt;` `&amp;`（所以文字里自带的 `<mark>` 到这里是 `&lt;mark&gt;`，伪造不了高亮），文字里自带的 `\x01` `\x02` 在入索引时就去掉了。客户端把它**当文本**处理：按字面 `<mark>` / `</mark>` 切开，每一段里把这三个实体各还原一次，再以文本节点显示，不要当 HTML 解析 |
| `session.promote` | C→D | scratch 会话转成项目（落在主根）。会话目录在备用目录里（主根不可用时建的）→ `invalid`，`data.reason = "scratch_on_fallback"` |

`node.info.capabilities.session_rewind` 声明以下方法（缺省 false），agent 的 `rewind`、`rewind_files` 声明对应范围。Twin 设备不能调用。

| 方法 | 方向 | 参数与结果 |
|---|---|---|
| `session.rewind_check` | C→D | `{ session_id, message_id }` → `{ target, conversation, files }`，每项为 `{ available, reason? }` |
| `session.rewind` | C→D | `{ session_id, message_id, scope }` → `{ seq, to_seq, conversation, files }`，范围为 `conversation`、`files` 或 `both`。后两个布尔值表示已完成的范围。未知范围解析成 `unknown`，请求这类范围返回 `invalid` |

只接受本会话自己开启新一轮且有原生回退点的用户消息。失败原因见 [daemon.md § 7.8](spec/daemon.md#回退到用户消息之前)。最新的对话回退目标仍允许单独恢复文件。文件恢复失败带 `data.reason`，`data.partial: true` 表示工作目录可能已部分恢复，此时另有普通 `notice` 警告。文件失败时不产生 `rewind` 事件。如果文件成功而对话失败，记录 `files` 事件，错误 `data.rewind_result` 带已完成的文件范围结果。

### 5.5 权限

| 方法 | 方向 | 说明 |
|---|---|---|
| `permission.request` | D→C notification | `{ session_id, request_id, kind, title, detail, options, expires_at_ms? }`。`kind` 取 `tool` / `plan` / `question` / `mode_change` / `other`；`options` 是 adapter 给出的可选答复，结构见 [spec/daemon.md § 9](spec/daemon.md#9-权限请求)。发给**所有**在线客户端，不只 watcher |
| `permission.respond` | C→D | `{ request_id, option_id?, message?, answers? }`；`kind = question` 时用 `answers` |
| `permission.list` | C→D | `{ session_id? }` → 未决请求列表，重连后先拉 |
| `permission.resolved` | D→C notification | `{ request_id, option_id, by_device }` |

多个客户端同时在线时，任一客户端答复即生效，其余客户端收到 `permission.resolved`；重复答复返回 `already_resolved`。daemon 自己也会答复：关联项目的目录在 turn 进行中变了（[ADR-33](decisions.md#adr-33-关联本机已有目录为项目) 第 5 条）时，放行的 `permission.respond` 被 daemon **消耗**并按拒绝答复 agent，发起答复的客户端得到 `not_found` 且 `data.reason = "project_dir_changed"`（不要重试；别的原因的 `not_found`——未知的 `request_id`、找不到会话——没有这个 `reason`），所有客户端收到 `permission.resolved { by_device: "daemon", 拒绝选项 }`，随后是 `error { code: not_found }` 和 `turn_done { reason: error }`；超时（`permissions.request_timeout`）和取消时 daemon 自动答复也用 `by_device: "daemon"`。

### 5.6 附件 / blob（[ADR-35](decisions.md#adr-35-附件经-blob-通道传到-daemon消息只带引用)、[ADR-44](decisions.md#adr-44-非图片附件落到会话工作目录)）

附件可以是图片或任意文件。`node.info.capabilities.blobs = true` 表示 daemon 支持这一组方法；`capabilities.file_attachments = true`（ADR-44）表示 daemon 能把任意文件交给任何会话的 agent——旧 daemon 没有这个字段（按 false），只收 agent 原生收的 mime（一般是 `image/png` `image/jpeg` `image/gif` `image/webp`），别的得到 `unsupported`。`node.info.attachment_limits { max_bytes, max_per_message, max_message_bytes }`（`capabilities.blobs` 为 true 时给出）是单个附件 / 每条消息个数 / 每条消息合计的上限，客户端据此在计算哈希和上传之前就拒绝超限的文件。agent 的 `capabilities.attachments` 是它能**原生**收的 mime（一般是图片），其它附件 daemon 复制到会话工作目录再在文字里附上路径，见下面「消息只带引用」。

| 方法 | 方向 | 说明 |
|---|---|---|
| `blob.put_begin` | C→D | `{ name, mime, size, sha256, purpose? }` → `{ blob_id, chunk_size, expires_at_ms }`。`purpose` 只给远程检查的 bundle 用（`"git_bundle"`，见本节末）。`mime` 接受任意值：去掉两端空白和 `;` 之后的参数、转小写；是 `type/subtype`（两段都是 RFC 6838 的 restricted-name：字母数字开头，之后是字母数字和 `!#$&-^_.+`，合计 ≤ 127 字节）就照记，否则（含空串、`*/*`）按 `application/octet-stream` 记录，**不报错**；只有规整后是 `image/png` `image/jpeg` `image/gif` `image/webp` 之一才在 `put_end` 校验文件头、读宽高，其它类型 daemon 不看内容。`size` 为 0 或超过 `sessions.max_attachment_bytes` → `invalid`（`data.reason = "too_large"`）；`name` 1–255 字节、不含 `/` `\` 和控制字符；`sha256` 是 64 位小写 hex。同一设备同时进行中的上传至多 8 个（再多 `busy`）；完成但没被引用的 blob 全节点合计超过 1 GiB → `busy`（`data.reason = "quota"`），数据目录所在卷剩余空间不够 `size + 1 GiB` → `busy`（`disk_full`）。名字不能含控制字符（Unicode Cc）、双向控制符（U+200E U+200F U+202A–U+202E U+2066–U+2069）和 U+2028 / U+2029。`chunk_size` 目前是 512 KiB |
| `blob.put_chunk` | C→D | `{ blob_id, index, data }` → `{}`。`data` 是标准 base64（带 padding），解码后长度必须正好是这一块应有的长度（最后一块是余数）；偏移 = `index × chunk_size`。可以乱序、并发、重发同一块（幂等）。上传不存在 / 已过期 / 已完成 → `not_found`；`index` 越界、长度不对、base64 不合法 → `invalid`；`put_end` 已经开始收尾 → `invalid`（`data.reason = "finalizing"`） |
| `blob.put_end` | C→D | `{ blob_id }` → `AttachmentRef { blob_id, name, mime, bytes, width?, height? }`。缺块 → `invalid`（`data.reason = "incomplete"`，上传保留，补发后再 `put_end`）；SHA-256 不符（`hash_mismatch`）或声明为图片的文件头和 mime 不符（`mime_mismatch`）→ `invalid`，上传作废。对已经完成的 blob 重复 `put_end`、以及并发的 `put_end` 都返回同一个结果。`put_end` 开始收尾后不再接受块，已经在写的块先写完再校验。文件头只是前缀比对（不解码图片），非图片 daemon 不看内容、也没有宽高。记录的 `name` 扩展名和**图片** mime 对不上时 daemon 在后面补上（`x.html` + `image/jpeg` → `x.html.jpg`），非图片的名字原样记录 |
| `blob.get` | C→D | `{ blob_id, offset?, max_bytes? }` → `{ blob: AttachmentRef, offset, data, eof }`。`max_bytes` 缺省和上限都是 512 KiB；`max_bytes = 0` 按 1 处理；`offset` 超过大小 → `invalid`；blob 不存在、还没 `put_end`、或者记录在而文件不在了 → `not_found`（文件不在时 `data.reason = "blob"`）。任何已配对设备都能读任何 blob |
| `blob.discard` | C→D | `{ blob_id }` → `{}`。丢掉一个进行中的上传，或已完成但还没被消息引用的 blob；已被消息引用 → `invalid`（`data.reason = "in_use"`）；不存在也返回成功（幂等） |

消息只带引用：`session.send` / `session.create` / `session.fork` 的 `attachments` 放 `blob.put_end` 的结果。daemon 逐个核对：blob 不存在 → `not_found`（`data.reason = "blob"`）；`name` / `mime` / `bytes` 和记录不一致、或已经被**别的**会话的消息引用（`blob_in_use`）→ `invalid`；一条消息至多 20 个附件、合计 ≤ 20 MiB（超了 `invalid` / `too_large`）。附件的 mime 在该会话 agent 的 `capabilities.attachments` 里时原生交给 adapter；**不在时不拒绝**，daemon 在开 turn / 插话时把它复制到 `<会话工作目录>/.anycon/attachments/<session_id>/<文件名>`，并在交给 agent 的文字末尾追加一段 `[Attached files, saved in the working directory]` 加每个文件一行 `- <相对工作目录的路径> (<mime>, <大小>)`。事件流里的 `user_message` 仍是用户原文和附件元数据，不含这段文字。复制失败时这个 turn 以 `error { code: "attachment_failed" }` 结束（消息没有交给 agent，重发即可）。细节（目录安全、重名、清理）见 [spec/daemon.md § 7.10](spec/daemon.md#710-附件adr-35)。积压的多条消息合并成一个 turn 时，附件累计超过 20 个或 20 MiB 就停，剩下的作为下一个 turn。`session.create` 带 `message_id` 的重试先按幂等返回第一次建好的会话，再核对附件（不会因为附件已经绑定到第一次的会话而得到 `blob_in_use`）。带附件时 `content` 可以为空串。第一次被引用时 blob 绑定到这个会话，随会话删除；没被引用的 blob 24 小时后回收，进行中的上传 10 分钟没有新块就作废。

分块在内层，hub 看到的只是若干个 `data` 信封。

**远程检查的 bundle**（[spec/daemon.md § 30.22](spec/daemon.md#3022-远程检查)，`capabilities.mirror_checks`）：`mirror` 种类的设备只能用 `blob.put_begin` / `put_chunk` / `put_end` / `discard` 上传 bundle：`put_begin` 不带 `purpose = "git_bundle"` → `forbidden`（`data.reason = "mirror_device"`）；`[mirror] checks`（或 `source`）关着时 `put_begin` → `forbidden`（`data.reason = "checks_off"`）；别的设备和本机连接带它 → `forbidden`（`data.reason = "not_mirror_device"`）。bundle 至多 64 MiB（超了 `invalid` / `too_large`，不受 `sessions.max_attachment_bytes` 限制），每台设备同时至多 2 个（上传中的和传完还没用掉的合计，超了 `busy`）。它和附件分开存，只能被这台设备的 `mirror.check_start` 用：`blob.get`、会话消息和别的设备都碰不到；传完 10 分钟没被用掉、或者 daemon 重启，就没有了。

### 5.7 预览（[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)）

`node.info.capabilities.preview = true` 表示 daemon 支持这一组方法且节点开着预览（`preview.enabled`）。隧道本身不走 JSON-RPC，见 § 11；端口策略见 [spec/daemon.md § 19](spec/daemon.md#19-预览)。

预览的目标是**本机端口**（dev server）或**项目目录**（目录预览，[ADR-62](decisions.md#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)：daemon 自己把目录里的文件按静态网站提供，规则见 [spec/daemon.md § 19.6](spec/daemon.md#196-目录预览)）。每张票据正好是其中一种：下面的 `port` / `dir` 正好有一个。`capabilities.preview_dir = true` 表示支持目录预览（旧 daemon 没有这个字段，按 false）。

| 方法 | 方向 | 说明 |
|---|---|---|
| `preview.open` | C→D | `{ port?, dir?, session_id? }` → `{ label, port?, dir?, ticket_id, psk, expires_at_ms, session_id? }`。为本机端口或项目目录签发一张票据：`label` 是这个端口 / 目录固定的预览 label（26 位小写 base32），`ticket_id` 32 位 hex，`psk` 64 位 hex（票据密钥，只交给预览页）；结果里的 `port` / `dir` 和参数里给的那个对应（`dir` 是 daemon 规整过的写法）。`dir` 是项目名（关联项目也用它的名字）或 `.scratch`（全部 scratch 会话的目录），只有一段。同一设备对同一端口 / 目录已有一张剩余有效期超过一半的票据时返回它。`port` 和 `dir` 不是正好给了一个、`port` 为 0、`dir` 为空 / 是 `.` 或 `..` / 以 `.` 开头（`.scratch` 除外）/ 带 `/` `\` NUL → `invalid`；端口不允许 → `forbidden`（`data.reason = "port_not_allowed"`）；预览关着 → `forbidden`（`disabled`）；`dir` 不是项目、或者目录不在（还没有 scratch 会话时的 `.scratch`）→ `not_found`；`session_id` 不存在 → `not_found`。旧 daemon 不认 `dir`，没有 `port` 时回 `invalid` |
| `preview.close` | C→D | `{ label }` → `{}`。作废这个 label 的全部票据，对用它们的隧道发 `GOAWAY { closed }`。不存在也返回成功 |
| `preview.list` | C→D | → `{ previews: [{ label, port?, dir?, ticket_id, session_id?, created_by, created_by_name, created_at_ms, expires_at_ms, tunnels }] }`：全部未过期的票据，`port` / `dir` 正好有一个 |
| `preview.ports` | C→D | `{ session_id?, include_blocked? }` → `{ ports: [{ port, source, session_id?, pid?, process? }], detection, blocked?: [{ port, pid?, process? }] }`。`source`：`session`（监听进程在会话的 agent 进程树 / 进程组里）、`workspace`（监听进程的工作目录在会话的工作目录里）、`config`（`preview.allow_ports`）。带 `session_id` 只列这个会话的（外加 `config` 的）。`detection = unavailable`：这台机器上没有可用的探测手段，只列 `config` 的。`include_blocked = true`（不带 `session_id` 时才有效）时多给 `blocked`：绑在回环 / 通配地址上、按端口策略现在不能预览的监听端口（含混合归属的），按端口升序，最多 200 个，探测不可用或预览关着时是空数组；不带 `include_blocked` 没有这个字段 |
| `preview.set_port_allowed` | C→D | `capabilities.preview_ports_admin = true` 时可用；`{ port, allowed }` → `{ allow_ports: [port] }`（写入后的 `preview.allow_ports`，升序）：把端口加进 / 移出 `preview.allow_ports`，已经在 / 本来就不在是成功的空操作。不要主人确认（理由见 [spec/daemon.md § 19.3](spec/daemon.md#193-端口策略)、[ADR-75](decisions.md#adr-75-远程放宽节点配置节点口令作为主人确认)）。`invalid`（`data.field = port`）：不在 1–65535（`range`）、是本机 hub 的端口（`hub_port`，只拦加入）、加进去会超过 64 个（`too_many`）；`forbidden`：`env_override`；自报 `mcp` 的连接和 Twin 设备 → `forbidden`。加入时审计 `preview.port_allowed` 并发 `settings_changed` 安全事件，移出审计 `preview.port_disallowed` |

票据密钥、令牌和预览 URL 都不写日志；`preview.open` / `preview.close` 记本地审计（不含密钥）。

### 5.8 清单（[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)）

`node.info.capabilities.todo = true` 表示 daemon 支持这一组方法；旧 daemon 没有这个字段（按 false），客户端不显示清单入口。每个节点一份个人清单，存在 daemon 的 SQLite 里，规格见 [spec/daemon.md § 21](spec/daemon.md#21-清单)。`title` / `body` 是用户内容，和会话内容一样只在 E2E 通道里走。

| 方法 | 方向 | 说明 |
|---|---|---|
| `todo.list` | C→D | `{ include_closed?, project?, limit?, before? }` → `{ todos: [Todo], has_more }`。缺省只给没关闭的（`done` / `dropped` 之外）；按 `(updated_ms, id)` 从新到旧；`before: { updated_ms, id }` 是上一页最后一项的这两个值；`limit` 缺省 200、上限 1000；一页另有 1 MiB 的字节预算（至少给一项），所以可能少于 `limit`，后面还有没给出的项时 `has_more = true` |
| `todo.get` | C→D | `{ id }` → `Todo`。只读，不审计、不通知；`id` 不存在 → `not_found`，不是小写 UUID → `invalid` |
| `todo.add` | C→D | `{ id, title, body?, project?, due_ms?, handler?, agent?, origin_session?, repeat? }` → `Todo`。`repeat`（周期规则，见 [spec/daemon.md § 26.9](spec/daemon.md#269-周期项和-pr-事件4b)）只由人设置，自报 `mcp` 或 `agent: true` → `forbidden`，不合法 → `invalid`（`data.field = "repeat"`）；模板的 `handler = twin` 表示每次复制出来的都交给 Twin。`id`（小写带连字符的 UUID，其它写法 `invalid`，不做规范化）已存在时原样返回已有的那一项（幂等，不改、不报错）；`agent: true` 是调用方自报「这是 agent 加的」，来自自报了 `mcp` 的本机连接的调用总是 agent 加的；`source` 和 `unreviewed` 由 daemon 填；`handler` 缺省 `me`，MCP 或 `agent: true` 设 `twin` 回 `forbidden`。参数不合法 → `invalid`（`data.field`）；未关闭的项已满 1000 → `invalid`（`data.field = "todos"`，`data.reason = "too_many"`）；未收下的 agent 项已满 100 → `invalid`（`data.reason = "too_many_unreviewed"`） |
| `todo.update` | C→D | `{ id, title?, body?, project?, due_ms?, state?, handler?, reviewed?, agent?, repeat?, clear?, if_active_run? }` → `Todo`。`if_active_run?: { run_id? }`（`capabilities.todo_run_guard = true` 的节点；旧节点忽略它）：把这一项从没关闭改成关闭时，不给就是有没结束的流程运行就先取消，`{}` 要求没有没结束的运行，`{ run_id }` 只同意取消这一次；不满足 → `invalid`（`data.field = "if_active_run"`，`data.reason = "run_active"`，`data.run_id`），什么都不改；别的改动忽略它（[spec/daemon.md § 21.3](spec/daemon.md#213-rpc)）。缺省的字段保持不变；`clear`（`project` / `due_ms` / `repeat`）在合并之后清空；`reviewed: true` 清掉 `unreviewed`；没有字段真的变了就是空操作（不改 `updated_ms`、不通知）；真的变了就把 `updated_ms` 设成 `max(现在, 旧值 + 1)`，对同一项严格递增；把已关闭的项改回没关闭的状态时和新建一样受 1000 个的上限（`invalid`，`data.reason = "too_many"`）。`id` 不存在 → `not_found`，不是小写 UUID → `invalid`。`handler` 接受 `me` / `twin`；MCP 或 `agent: true` 设 `twin` → `forbidden`；未收下项须同次明确 `reviewed: true`，否则 `invalid` / `unreviewed`；处理人变化记「经过」和审计 |
| `todo.delete` | C→D | `{ id, if_updated_ms?, if_active_run? }` → `{}`，物理删除。`if_active_run` 的写法和错误同 `todo.update`，先看 `if_updated_ms`。`id` 不存在 → `not_found`，不是小写 UUID → `invalid`。给了 `if_updated_ms` 而这一项现在的 `updated_ms` 不是它：什么都不删，`invalid`（`data.field = "if_updated_ms"`，`data.reason = "changed"`，`data.updated_ms` 是现在的值） |
| `todo.changed` | D→C notification | `{ id, todo?, deleted }`：新建、修改、删除后发给**所有**在线客户端，包括发起的那一台；`deleted = true` 时没有 `todo` |
| `todo.dispatch_preview` | C→D | `{ id, no_push?, project? }` → `{ first_message, segments, rules_text }`（`project` 只影响 `rules_text`，见 § 5.9）。此刻 `todo.dispatch` 会发出的第一条消息，一字不差；`segments: [{ kind, text }]` 是同一条消息按段拆开（`kind`：`title` / `body` / `earlier_reports` / `state_usage` / `closing_report` / `no_push` / `twin_note`，未知值落到 `unknown`；旧 daemon 没有这个字段，按空读）（同一个组装函数、同一套「之前的结果」的选法；先把这一项排着的结果记下来，和派发一样）。只有一个副作用：把这一项排着、还没记的结果先记进「经过」（有的话，和派发之前的那一步一样会广播 `todo.event`；这一项的 `activity` 因此变了才跟一条 `todo.changed`）；不开会话、不审计、不发推送通知。`no_push` 缺省 `true`；`id` 的校验同 `todo.dispatch`：不存在 → `not_found`，已关闭 → `invalid`（`data.reason = "closed"`），不是小写 UUID → `invalid`；自报了 `mcp` 的本机连接 → `forbidden` |
| `todo.dispatch` | C→D | `{ id, agent, project?, workspace?, settings?, no_push?, message_id?, note?, origin_session? }` → `{ todo: Todo, session: SessionSummary }`。从一项开一个会话（走 `session.create` 同一条路径）、关联、每轮的结果记进「经过」；不改 `state`，会话的情况是返回的 `Todo.activity`（算出来的）；`no_push` 缺省 `true`（所选 agent 没有 `no_push` 选项 → `unsupported`，`data.reason = "no_push"`；agent 不可用 → `agent_unavailable`，先于它）。`message_id` 可选（≤ 128 字节），幂等：同一个值重试返回第一次的结果，参数和第一次不一样 → `invalid`（`data.field = "message_id"`）。已关闭 → `invalid`（`data.reason = "closed"`），周期项（模板）→ `invalid`（`data.reason = "repeat_template"`），没有项目 → `invalid`（`data.field = "project"`），已派发 20 次 → `invalid`（`data.reason = "too_many_sessions"`），项目或项不存在 → `not_found`，自报了 `mcp` 的本机连接 → `forbidden`。`origin_session` 表示这次派发是那个会话里的 agent 替用户发起的（`capabilities.dispatch_from_session = true` 的节点才认）：那个会话当前这一轮不是人发消息开的 → `forbidden`（`data.field = "origin_session"`，`data.reason` 是 `not_found` / `unattended` / `turn`），通过之后「经过」里的 `by` 是开那一轮的人、另带 `session_id`，不能用危险模式，也不清 `unreviewed`（[spec/daemon.md § 22.9](spec/daemon.md#229-会话里的-agent-替用户派发开始运行)）。全部或全无。规格见 [spec/daemon.md § 22](spec/daemon.md#22-派发)；没有这个方法的旧 daemon 回 `unsupported`（`method not found`） |
| `todo.repeat_now` | C→D | `{ id }` → `Todo`（新复制出的一项）：现在执行一次周期项，不动它的下一次时间；`capabilities.todo_repeat_interval = true` 才有；只由人调用（[spec/daemon.md § 26.9](spec/daemon.md#269-周期项和-pr-事件4b)）。拒绝的情形：`not_found`、`invalid`（`data.reason` 是 `not_template` / `closed` / `unreviewed` / `previous_open` / `too_many`；`previous_open` 带 `data.todo_id`）、`forbidden` |
| `todo.repeat_preview` | C→D | `{ id, title?, body?, project?, keep_state?, state_hint_off?, no_push? }` → `{ first_message, segments, rules_text, state_usage_text, state_count }`：周期项（模板）复制出来的下一项被派发时的第一条消息，分段；给了的字段代替存着的值（表单里还没保存的内容），校验同 `todo.add`；`id` 不在库里时给了 `title` 就按还没保存的模板处理（条数为 0），没给 → `not_found`。只读。`capabilities.todo_repeat_state = true` 才有；自报 `mcp`、Twin、Twin 设备 → `forbidden`（[spec/daemon.md § 26.11](spec/daemon.md#2611-周期项的跨次状态)） |
| `todo.state_get` · `todo.state_set` · `todo.state_delete` · `todo.state_list` · `todo.state_unseen` · `todo.state_clear` | C→D | 周期项的跨次状态：开着 `repeat.keep_state` 的模板上一张「键 → 值」表（键 ≤ 200 字节、不含控制字符，值 ≤ 1 KiB，每个模板最多 2000 条，满了淘汰最久没写过的）。`id` 是模板或它复制出来的项，结果里的 `template_id` 是模板。`get { id, key }` → `{ template_id, entry?: { key, value, written_ms } }`；`set { id, key, value? }` → `{ template_id, count, evicted? }`；`delete { id, key }` → `{ template_id, deleted, count }`；`list { id, prefix?, after?, limit? }` → `{ template_id, entries, total, matched, has_more }`；`unseen { id, keys }`（≤ 2000 个）→ `{ template_id, unseen }`；`clear { id }` → `{ template_id, removed }`（以前是模板、清掉了 `repeat` 的项名下还有条目时也能清）。除 `clear` 外都另收 `agent?` / `origin_session?`。错误：`invalid`（`data.reason` 是 `not_repeating` / `template_gone` / `state_off` / `empty` / `length` / `control` / `too_many`）、`forbidden`（`twin` / `origin_session`；`clear` 由 `mcp` 或 `agent: true` 发起是 `agent`）、`not_found`。读写不动 `updated_ms`、不发 `todo.changed`。`capabilities.todo_repeat_state = true` 才有（[spec/daemon.md § 26.11](spec/daemon.md#2611-周期项的跨次状态)） |
| `todo.state_changed` | D→C notification | `{ id, count }`：模板的跨次状态变了（写入、删掉一条、清空），`id` 是模板，只有条数；Twin 设备收不到 |
| `todo.history` | C→D | `{ id, before_seq?, limit? }` → `{ events: [TodoEvent], has_more }`，按 `seq` 从新到旧；`limit` 缺省 50、上限 200；`before_seq` 只给 `seq` 更小的 |
| `todo.event` | D→C notification | `{ todo_id, event: TodoEvent }`：这一项的「经过」多了一条，发给所有在线客户端 |

`Todo { id, title, body, project?, state, handler: me \| twin, due_ms?, source { kind: device \| local \| agent \| twin（`twin` 带 `device_id`：别的节点的 Twin 设备经 Twin 连接记的项；客户端遇到别的值按「不是人加的」处理，不报错）, device_id?, session_id? }, unreviewed, created_ms, updated_ms, closed_ms?, sessions: [session_id], activity?, remote?: [{ node_id, todo_id }] }`（`remote` 是这一项派到别的节点的远程项，只追加，缺省为空，A 侧写）（`sessions` 是派发出的会话，旧 daemon 没有，按空读；`activity` 是 `working` / `waiting` / `review`，daemon 每次返回这一项时按派出的会话此刻的状态算出来，不存储、不动 `updated_ms`、不进审计，已关闭或没派发过的项没有，[spec/daemon.md § 22.3](spec/daemon.md#223-关联和-activity)），`handler` 缺省 `me`，未知值按 `me` 显示；`state` 取 `open` / `working` / `waiting` / `review` / `done` / `dropped`。`title`（≤ 200）、`project`（≤ 200）和 `[hub] group`（≤ 40）的长度都按 Unicode 码点数，`body`（≤ 16 KiB）按 UTF-8 字节。

`TodoEvent { seq, ts_ms, kind, … }`（`kind` 是标签，其余字段和它同一层）：`dispatched { session_id, agent, workspace_mode, no_push, by { kind, device_id?, session_id? }, rules?, rules_skipped? }`（§ 5.9；`by.session_id` 有值表示是那个会话里的 agent 替这个人做的）、`result { session_id, turn, text, truncated, run_id? }`（`text` ≤ 4 KiB，是 agent 写的会话内容，按不可信内容渲染；`run_id` 有值表示是那次流程运行结束之后在它的会话里做的，普通派发的会话没有）、`state { from, to, by { kind, device_id? } }`（人改了状态才记；会话引起的变化是 `activity`，不进「经过」）。Twin 还会追加 `remote_dispatched { node_id, todo_id, session_id }`（派到了另一个节点，那个节点上的项和会话）、`remote_result { node_id, session_id, text }`（取回了那里的一次结果，`text` 同 `result`；[spec/daemon.md § 27.4](spec/daemon.md#274-a-上twin-怎么用-b)，A 侧写，这一侧还没有）、`handed_back { reason, run_id?, done? }`（`done = true`：Twin 认为做完了、请人确认，不是没做完；缺省为 false，旧事件没有它）、`taken_over { by, node_id? }`（`node_id` 有值表示接手发生在那个节点上：Twin 所在的节点取回 B 上的接手时记的，B 自己记的没有它）、`twin_decision { run_id, action, reason, skip_reason?, skip_detail? }`（缺少 `skip_reason` 表示已执行或旧事件；`skip_detail` 是 daemon 为 `invalid` 决定生成的校验代码；没有字符串理由时 `reason` 为空）、`twin_question { question_id }`、`handler { from, to, by }`、`pr_event { session_id, event: checks_failed | merged | closed | reviewed, url? }`（Twin 派出的会话的 PR 有了变化，不含评审正文；字段叫 `event`，因为 `kind` 是标签）、`state_usage { session_id, turn, reads, writes }`（这一轮里 agent 读写跨次状态的次数，紧跟这一轮的 `result`）；未知 `kind` 忽略显示，解析不能失败。Twin 操作者是 `{ kind: twin, id: <请求方> }`。`SessionSummary` 多一个可选的 `todo_id`：会话从哪一项派出。`TodoRepeat` 多两个可选的布尔 `keep_state` / `state_hint_off`（缺省 false，false 时不出现，只由人设置）。`PROTOCOL_VERSION` 不变。

### 5.9 决策档案（[ADR-54](decisions.md#adr-54-清单决策档案和-twin都在-daemon-上twin-不能批准权限)）

`node.info.capabilities.rules = true` 表示 daemon 支持这一组方法；旧 daemon 没有这个字段（按 false），客户端不显示规则入口。每个节点一份规则，存在 daemon 的 SQLite 里，生效的规则在建会话时写进会话的 `system_prompt_append`（`AgentInfo.capabilities.system_prompt` 为 true 的 agent）。规格见 [spec/daemon.md § 23](spec/daemon.md#23-决策档案)。规则的 `text` 是用户内容，和会话内容一样只在 E2E 通道里走。

| 方法 | 方向 | 说明 |
|---|---|---|
| `rule.list` | C→D | `{ status?, project? }` → `{ rules: [Rule], budget: { cap, node_bytes, projects } }`。一次给全（不含 `rejected` 的总数上限 300，`rejected` 的另有 300，满了自动删最早否决的，不翻页），按 `created_ms` 从早到晚（同一毫秒的按写入先后）；`project` 只给项目等于它的规则（不含全节点规则）；`budget` 只算生效的规则，不随过滤条件变 |
| `rule.add` | C→D | `{ id, text, project?, status?: active \| pending \| disabled \| rejected, sync?: node \| group, source?: { kind: manual \| answer, session_id?, request_id? }, agent?, origin_session? }` → `Rule`。`id`（小写带连字符的 UUID）已存在时原样返回已有的那一条（幂等）；`status` 缺省 `active`；`agent: true` 是调用方自报，来自自报了 `mcp` 的本机连接的调用总是 agent 写的：状态强制为 `pending`、同步范围强制为 `node`、来源强制为 `agent`；这时 `origin_session`（这条规则是哪个会话里的 agent 提的）在会话存在时记进 `source.session_id`。`text` 去掉首尾空白后 1–600 个码点，可以多行，除换行外不含控制字符，不含 U+2028 / U+2029，不含双向控制符和零宽字符 → 否则 `invalid`（`data.field = "text"`，看不见的字符 `data.reason = "invisible"`）；不含 `rejected` 的总数已满 300 → `invalid`（`data.field = "rules"`，`data.reason = "too_many"`）；agent 写的、而 agent 提的待确认规则已满 50 → `invalid`（`data.reason = "too_many_pending"`）；生效后会超出注入的字数上限 → `invalid`（`data.reason = "over_budget"`，`data.bytes`、`data.cap` 是这次改动之后一个会话拿到的字节数和上限） |
| `rule.update` | C→D | `{ id, text?, project?, clear?, status?, sync?, if_updated_ms? }` → `Rule`。缺省的字段保持不变；`clear`（`project`）在合并之后清空；没有字段真的变了就是空操作（不改 `updated_ms`、不通知、不审计）；真的变了就把 `updated_ms` 设成 `max(现在, 旧值 + 1)`，对同一条严格递增。`if_updated_ms` 给了而和现在的不同 → `invalid`（`data.field = "if_updated_ms"`，`data.reason = "changed"`，`data.updated_ms` 是现在的值）。变成 `active`、或改了 `active` 规则的文字 / 项目而超出字数上限 → `over_budget`。自报了 `mcp` 的本机连接 → `forbidden`（先于 `not_found`）。`status` 是 `pending` \| `active` \| `disabled` \| `rejected`，别的值 → `invalid` |
| `rule.delete` | C→D | `{ id, if_updated_ms? }` → `{}`，物理删除；`if_updated_ms` 的语义同 `rule.update`。`id` 不存在 → `not_found`；自报了 `mcp` 的本机连接 → `forbidden` |
| `rule.preview` | C→D | `{ project? }` → `{ text, rule_ids, bytes }`：现在开一个这个项目的会话（缺省：不属于任何项目的会话）会注入的那段文字、写进去的规则 id（按在文字里的顺序）和 `text` 的 UTF-8 字节数；没有生效的规则时 `text` 为空串。只读：不改 `last_injected_ms` |
| `rule.changed` | D→C notification | `{ id, rule?, deleted }`：新建、修改、删除后发给**所有**在线客户端，包括发起的那一台；`deleted = true` 时没有 `rule`。空操作、重复的 `rule.add`、`last_injected_ms` 和 `last_referenced_ms` 的变化不发；daemon 标过期和人恢复发 |
| `rule.extract` | C→D | `{ session_id }` → `{ run?: ExtractRun, points }`：把会话的决策点交给判断后端提炼成待确认的规则（[spec/daemon.md § 23.9](spec/daemon.md#239-提炼)）。`points = 0` 时什么都不做、没有 `run`；否则立即返回 `status = running` 的 `run`，结束时发 `rule.extract_done`。`invalid` 的 `data.reason`：`not_configured`、`budget`、`busy`；自报了 `mcp` 的连接 → `forbidden`。`capabilities.rule_extract` 为 true 时才有 |
| `rule.extract_runs` | C→D | `{ session_id?, limit? }` → `{ runs: [ExtractRun], used_today, daily_calls }` |
| `rule.extract_done` | D→C notification | `{ run: ExtractRun }`：一次提炼结束时发给所有在线客户端 |
| `twin.get` | C→D | `capabilities.twin = true` 时可用；`{ requester? }` → `{ scope, state, enabled, configured, today: { dispatches, judge_calls }, working, waiting }`（[spec/daemon.md § 26.8](spec/daemon.md#268-rpc)）。`requester` 缺省是本机 Twin，也可以是一台 `twin` 种类的已配对设备的设备 id（读 B 给这条 Twin 连接的范围），否则 `not_found` |
| `twin.set` | C→D | `{ requester?, paused?, projects?, agent?, model?, mode?, max_sessions?, daily_dispatches?, clear? }` → `TwinGetResult`；`clear` 在合并后清空 `agent` / `model` / `mode`；`requester` 同 `twin.get` |
| `twin.wake` | C→D | `{}` → `{}` |
| `twin.dry_run` | C→D | `{}` → `{ run: TwinRun }`；决定含动作参数 `note?` / `question?` / `options?`，只校验不执行，计一次判断调用 |
| `twin.runs` | C→D | `{ limit?, before_ms? }` → `{ runs: [TwinRun] }` |
| `twin.delete_runs` | C→D | `capabilities.twin_delete_runs = true` 时可用；`{ from_ms, to_ms }` → `{ deleted }`：删除本机 Twin 在 `[from_ms, to_ms)` 里开始、已结束的运行记录，只由人调（[spec/daemon.md § 26.8](spec/daemon.md#268-rpc)） |
| `twin.stats` | C→D | `capabilities.twin_stats = true` 时可用（旧 daemon 没有这个字段，读作 false）；`{ days? }` → `{ days: [TwinDayStats] }`，只读（[spec/daemon.md § 26.8](spec/daemon.md#268-rpc)）。该能力同时表示 `twin.get` 带 `last_run` / `next_wake_ms` / `queued` / `deferred`、`TwinRun` 带 `usage` |
| `twin.questions` | C→D | `{ open_only? }` → `{ questions: [TwinQuestion] }` |
| `twin.answer` | C→D | `{ id, answer }` → `TwinQuestion` |
| `twin.changed` | D→C notification | `{ state, run? }`。本机 Twin 的状态或运行变了；Twin 连接建立、断开、上线、下线时也发（客户端据此重读 `twin.links`） |
| `twin.question` | D→C notification | `{ question: TwinQuestion }` |
| `twin.link` | C→D | A 上：`{ code, node_id }` → `TwinLink { node_id, name, group?, fingerprint, paired_ms, online, status? }`，用 B 的 `node.twin_link_code` 的短码建立 Twin 连接（[spec/daemon.md § 27.2](spec/daemon.md#272-建立和断开)）。只由人调用（`twin` 设备和自报 `mcp` 的连接 → `forbidden`）；节点 id 对不上、短码不对等失败带 `data.reason`（`node_mismatch`、`not_found`、`timeout`、`forbidden`、`no_hub`、`offline`、`hub_changed`、`hub_unsupported`、`hub_rate_limited`（`busy`）…）。成功后发 `twin.changed` |
| `twin.links` | C→D | A 上：`{}` → `{ links: [TwinLink] }`，每条带在不在线和上一次的 `twin.peer_status`。只由人调用 |
| `twin.unlink` | C→D | A 上：`{ node_id }`：忘掉这一条 Twin 连接（关传输、删记录；没有这条 → `not_found`），B 上的设备记录要在 B 上吊销。只由人调用，发 `twin.changed` |
| `twin.peer_status` | C→D | B 上：`{}` → `{ name, group?, projects, agents: [{ id, label, ready }], remaining_sessions, remaining_dispatches, paused, accept_links }`：B 对这条 Twin 连接开放了什么、还剩多少，只给调用的这条连接自己的；只有 `twin` 种类的设备能调，别的调用方 `forbidden`（`data.reason = "not_twin_device"`）。`twin` 设备能调的方法只有一张白名单，通知也只收自己的项和会话的四种（[spec/daemon.md § 27.3](spec/daemon.md#273-b-上twin-设备能做什么)）：名单之外 `forbidden`，`data.reason = "twin_device"` |

`Rule { id, text, project?, status: pending \| active \| disabled \| rejected, sync: node \| group, source { kind: manual \| answer \| extracted \| agent, session_id?, seq?, request_id?, device_id? }, created_ms, updated_ms, last_injected_ms?, last_referenced_ms?, stale? }`（`stale` 缺省 false、线路上省略：生效的规则 60 天没被用到，daemon 标上，不注入、不计字数预算，只有人用 `rule.update { stale: false }` 恢复；[spec/daemon.md § 26.10](spec/daemon.md#2610-规则的过期和以后都这样4c)）。`status`、`source.kind`、`sync` 遇到不认识的值（更新的 daemon）解析成 `unknown`：客户端按「不生效」「不是人写的」显示，不报错；daemon 自己不产生也不接受 `unknown`。`sync` 新建缺省 `node`；`group` 只接受全节点、非待确认的规则，否则 `invalid`（`data.field = "sync"`，`data.reason = "not_syncable"`）。同步由 Web 的持久化最后期望队列完成，daemon 不跨节点通信（[spec/daemon.md § 23.8](spec/daemon.md#238-同组节点之间的同步)）。`text` 按 Unicode 码点算（≤ 600），注入的上限（4096）按 UTF-8 字节算。

`RpcErrorData` 多两个可选字段 `bytes` 和 `cap`（只有 `over_budget` 带）。`todo.dispatch_preview` 的结果多一个 `rules_text`（此刻会注入这一项的项目的会话的规则文字，没有生效的规则时为空串）；`TodoEvent` 的 `dispatched` 多两个可选字段：`rules`（注入的规则 id，没有注入时省略）和 `rules_skipped`（`unsupported`：有规则但所选 agent 收不到）。`AgentInfo.capabilities.system_prompt`（旧 daemon 没有，按 false）。`PROTOCOL_VERSION` 不变。

### 5.10 镜像（[ADR-79](decisions.md#adr-79-镜像会话归项目所在的节点agent-来自别的节点工具在项目那边执行)）

规格见 [spec/daemon.md § 29](spec/daemon.md#29-镜像)。两个节点：A（源节点，有 agent）和 B（镜像节点，有项目）。B 以一台 `mirror` 种类的设备连到 A，会话在 B 上，agent 进程在 A 上，读写文件和跑命令的工具在 B 上执行。`node.info.capabilities.mirror_source` / `mirror_target` 为 true 表示这个 daemon 能当 A / 能当 B（旧 daemon 没有这两个字段，按 false）；`node.info` 另带 `mirror_source` / `mirror_target` 两个开关的当前值。`AgentInfo.host { node_id, name }` 出现时表示这个 agent 是别的节点的（镜像 agent）；`AgentInfo.capabilities.mirrorable` 表示它能被别的节点镜像。

下表的方向：「本机」是只在 A 的本机 socket 上能调的请求（经 hub 或本地直连来的任何调用方都是 `forbidden`），`B→A` 是镜像设备对 A 的请求，`A→B` 是 A 推给镜像设备的通知，`C→D` 是人的客户端对节点的请求。`B→A` 的方法只有 `mirror` 种类的设备能调，且 `mirror` 设备只能调这一组、裁剪过的 `node.info` 和上传 bundle 的 `blob.*`（§ 5.6；名单之外 `forbidden`，`data.reason = "mirror_device"`）；`A→B` 的通知里带 `run_id` 的三种只推给拥有这个运行的那台镜像设备，`mirror.check_done` 只推给发起那条检查的镜像设备，`mirror.status_changed` 只推给镜像设备。`mirror.event`、`mirror.call`、`mirror.result` 的内容是会话内容，只在 E2E 通道里走，两边都不写进日志和审计。

| 方法 | 方向 | 说明 |
|---|---|---|
| `node.mirror_link_code` | C→D | A 上：`{}` → `{ code, expires_ms }`：开一次只接受 `kind = mirror` 的设备的短码配对（16 位，10 分钟，和 `node.pair_begin`、`node.twin_link_code` 共用「同时只有一个」）。只由人调用；`[mirror] source = false` → `forbidden`；没连上 hub → `unsupported`；节点在 hub 上还没有固定身份 → `invalid`，`data.reason = "not_paired"`（[spec/daemon.md § 29.2](spec/daemon.md#292-镜像连接)） |
| `mirror.link` | C→D | B 上：`{ code, node_id, confirm? }` → `MirrorLink { node_id, name, fingerprint, paired_ms, online, status?, device_id? }`（`device_id` 是 B 的镜像设备在 A 上登记的设备 id，A 上给这条连接设范围时用它当 `requester`；旧 daemon 不给）。经 hub 调用要带 `confirm`（B 的节点口令），本机 socket 上不用。只由人调用。成功后发 `mirror.changed` |
| `mirror.links` | C→D | B 上：`{}` → `{ links: [MirrorLink] }`，每条带在不在线和上一次的 `mirror.status` |
| `mirror.unlink` | C→D | B 上：`{ node_id }` → `{}`：B 忘掉这一条连接；A 上的设备记录要在 A 上吊销 |
| `mirror.changed` | D→C notification | B 上：`{}`。连接列表或某条连接的状态变了，客户端重读 `mirror.links` |
| `mirror.scope_get` | C→D | A 上：`{ requester }` → `{ scope: MirrorScope, used_turns, used_checks }`。`requester` 是镜像设备的设备 id；`used_checks` 是今天用了几次远程检查 |
| `mirror.scope_set` | C→D | A 上：`{ requester, paused?, agents?, models?, max_runs?, daily_turns?, checks?, daily_checks?, max_checks? }` → `MirrorScope { paused, agents, models, max_runs, daily_turns, checks?, daily_checks, max_checks }`。只改给出的字段；`agents` 为空表示什么都不给，`models` 为空表示范围内 agent 的全部模型。`checks: [{ project, names }]` 整份替换，空列表清除（缺省空；至多 20 个项目、每个至多 20 个名字）；`daily_checks` 缺省 20（1–1000），`max_checks` 缺省 1（1–4）。后三项经 hub 只能收紧（`checks` 是原来的子集，两个数不大于原来的），放宽 → `forbidden`（`data.reason = "local_only"`），本机通道上随意。`checks` 里新加的项目要此刻存在，否则 `invalid`（`data.field = "checks"`，`data.reason = "no_project"`）；原来就在范围里的条目不复查 |
| `mirror.status` | B→A | `{}` → `{ name, enabled, paused, agents: [MirrorAgent], remaining_runs, remaining_turns, checks? }`（`checks { projects: [{ project, names, defined }], remaining, max }` 在 `[mirror] checks` 开着、检查范围不空时给：`defined` 是 `names` 里此刻有定义的，`remaining` 是今天还剩几次，不带命令行）：A 对这条连接开放了什么、还剩多少。`agents` 只列范围内能被镜像的；`MirrorAgent { id, label, version?, status, issue?: { code, message }, models, allow_custom_model }` 是专门的类型，带不了可执行文件路径、登录身份和修复命令 |
| `mirror.spawn` | B→A | `{ run_id, agent, settings: { model?, thinking? }, context: { environment, claude_md?, agents_md?, system_prompt_append? }, tools: [{ name, description, input_schema, read_only }] }` → `{ resumed }`。`run_id` 是 B 生成的 UUID；A 见过它就续接，没见过就开新对话。`context` 和 `tools` 每次由 B 重新给。拒绝的 `data.reason`：`out_of_scope`、`no_capacity`、`budget`、`paused`、`source_off`、`agent_not_ready` |
| `mirror.send` | B→A | `{ run_id, turn, message_id, text }` → `{}`：一条用户消息，开一轮。`turn` 是 B 分配的 `MirrorTurnId`（见下），A 在这一轮结束时原样带回 |
| `mirror.respond` | B→A | `{ run_id, request_id, decision: { option_id?, message?, answers?, automatic? } }` → `{}`：答复 agent 自己的提问。工作区工具的放行不经过 A。`automatic = true`：这个答复是 B 的 daemon 自己给的，不是人答的（缺省 `false`） |
| `mirror.cancel` | B→A | `{ run_id, turn }` → `{}`：取消这一轮；已经结束的一轮是空操作 |
| `mirror.set_settings` | B→A | `{ run_id, settings }` → `{ restart_required }` |
| `mirror.shutdown` | B→A | `{ run_id }` → `{}`：关掉进程，运行记录留着供续接 |
| `mirror.forget` | B→A | `{ run_id }` → `{}`：删掉运行记录 |
| `mirror.attach` | B→A | `{ run_id, after_seq }` → `{ gap }`：重连后接回一个运行，A 从 `after_seq` 之后按序号补发三种通知，并重发序号在那之前、还没有结果的 `mirror.call`（被撤回的调用算已经结束，不重发）。`gap = true` 表示补不上，B 把会话标成 `interrupted` |
| `mirror.ack` | B→A | `{ run_id, seq }` → `{}`：累计确认，`seq` 之前（含）的都收到了 |
| `mirror.result` | B→A | `{ run_id, call_id, content: [MirrorContent], is_error }` → `{}`：一次工作区工具调用的结果。A 按 `call_id` 去重 |
| `mirror.check_start` | B→A | 远程检查（[spec/daemon.md § 30.22](spec/daemon.md#3022-远程检查)；这里的 A 是执行检查的节点）：`{ check_id, project, name, base_sha, input_sha, bundle? }` → `{ accepted_ms }`。`check_id` 是 B 生成的小写带连字符 UUID，参数相同的重发原样返回、不跑第二遍（`bundle` 不算参数），参数不同 → `invalid`（`data.field = "check_id"`）。`bundle` 是 `purpose = "git_bundle"` 上传的 `blob_id`。按下面的顺序检查，报第一个：`forbidden`：`checks_off`、`out_of_scope`；`busy`：`paused`（范围暂停着；正在跑的检查不受影响）；`invalid`：`no_project`、`undefined`；`busy`：`budget`、`no_capacity`；`invalid`：`base_missing`、`need_bundle`、`bundle_missing`、`bad_bundle`（都在 `data.reason`）。daemon 正在关停时 → `busy`（`data.reason = "closing"`）。和这台设备别的请求并行处理 |
| `mirror.check_get` | B→A | `{ check_id }` → `MirrorCheck`；还在跑时 `status = running`。不存在或已经清掉（结束 24 小时后）→ `not_found`；别的设备的 → `forbidden` |
| `mirror.check_cancel` | B→A | `{ check_id }` → `{}`：杀掉进程树，记 `cancelled`；已经结束的是空操作。`not_found` / `forbidden` 同 `check_get` |
| `mirror.check_done` | A→B notification | `MirrorCheck { check_id, status, result?, output?, exit?, error? }`：`status` 是 `done`（带 `result: pass \| fail` 和 `output`）、`failed`（`error.code`：`spawn`、`git`、`interrupted`）、`cancelled`；`exit { code?, signal?, timed_out? }` 只给 B 记审计。`output` 是命令输出的末尾，按会话内容对待。不带序号，丢了由 `mirror.check_get` 补 |
| `mirror.event` | A→B notification | `{ run_id, seq, event: MirrorEvent }` |
| `mirror.call` | A→B notification | `{ run_id, seq, call_id, tool, input, tool_use_id?, parent_tool_use_id? }`：请 B 执行一次工作区工具。`call_id` 在一次运行里唯一，B 按它幂等 |
| `mirror.call_cancel` | A→B notification | `{ run_id, seq, call_id }`：撤回一次还没有结果的调用 |
| `mirror.tool_list` | 本机 | A 上，只在本机 socket 上能调：`{ token }` → `{ tools: [MirrorToolSpec] }`。工作区 server（`anycon` 的隐藏子命令，agent 经 MCP 连它）用它取这个运行的工具表。`token` 是 daemon 拉起 agent 时给这个运行的一次性令牌，运行结束就失效；不对或已失效 → `forbidden`，`data.reason = "bad_token"`。令牌只是护栏：本机 socket 的权限是本机用户的，同一个用户的进程读得到别的进程的环境 |
| `mirror.tool_call` | 本机 | `{ token, id, tool, input, tool_use_id? }` → `{ content: [MirrorContent], is_error }`：一次工具调用，变成给 B 的 `mirror.call`，等到 `mirror.result` 才返回，没有超时（B 上可能在等人审批）。`id` 是工作区 server 给这次调用起的标识，只用来撤回。工具名不在表里 → `invalid`，`data.reason = "unknown_tool"` |
| `mirror.tool_cancel` | 本机 | `{ token, id }` → `{}`：撤回还没返回的那次调用（给 B 发 `mirror.call_cancel`）；不认识的 `id` 是空操作。发起调用的连接断了也算撤回 |
| `mirror.status_changed` | A→B notification | `{}`：B 上次读到的 `mirror.status` 可能过期了（这条连接的范围改了、暂停或恢复了、A 的 agent 列表或范围里项目的检查定义变了、`[mirror] checks` 开了或关了），B 再读一次。不带序号，丢了也没关系：B 另有兜底的刷新。`remaining_runs` / `remaining_turns` 的变化不发 |

`mirror.event`、`mirror.call`、`mirror.call_cancel` 共用一个序号空间：`seq` 每个运行从 1 递增，B 按序处理，所以调用之前的文字先到，撤回也不会在断线时丢掉。

`MirrorTurnId`（`type` 是标签）：`user { generation, sequence }` 是 B 发消息开的一轮，`generation` 是 B 这一次连接随机生成的 UUID，`sequence` 在它里面从 1 递增；`source { marker }` 是 A 上的 agent 自己开的一轮，`marker` 在一次运行里唯一。两种是两个名字空间，互相对不上。

`MirrorEvent`（`type` 是标签）：`session { event }`（§ 6 的会话事件）、`permission { request_id, kind, title, detail, options, expires_in_ms? }`、`permission_withdrawn { request_id }`、`turn_started { marker }`、`turn_done { turn, reason, usage? }`、`background { tasks }`、`title { title }`、`exited { code?, error? }`、`disconnected { message }`。没有「已启动」「续接句柄更新」「回退点」这几种：续接信息只有 B 自己的 `run_id`。不认识的 `type` 读作 `unknown`：接收方跳过它，照常推进和确认这个序号。B 对收到的事件再按允许表过滤（[spec/daemon.md § 29.8](spec/daemon.md#298-事件和可靠性)）。

`MirrorContent`（`type` 是标签）：`text { text }`、`image { mime, data }`（`data` 是 base64）。

设备种类多一个 `mirror`：普通短码、Twin 短码、接入码和节点口令遇到它都拒绝（`reason = mirror_not_allowed`）。安全事件多四种：A 上 `mirror_source_linked` / `mirror_source_unlinked`，B 上 `mirror_target_linked` / `mirror_target_unlinked`。

**`auto` 模式用到的字段和方法**（[ADR-83](decisions.md#adr-83-镜像的-auto-模式项目节点按连接信任源节点上-agent-自己的审查器)，规格 [spec/daemon.md § 29.14](spec/daemon.md#2914-auto-模式)）。字段都是布尔值，不带就按 `false`，所以旧版本的一方照常工作，只是没有这个模式：

| 位置 | 字段 | 含义 |
|---|---|---|
| `MirrorAgent` | `reviewer` | A 上这个 agent 被镜像时有能用的审查器 |
| `mirror.spawn` / `mirror.set_settings` 的 `settings` | `review` | B 要这个运行用审查器 |
| `mirror.spawn` 的 `tools[]` | `review` | 这个工具的调用在审查的运行里要先过审查器 |
| `mirror.call` | `reviewed` | A 报的：这次调用被审查器放行过。B 核实不了它 |
| `MirrorLink` | `trust_reviewer` | B 的主人是否信任这条连接上的审查器 |
| `AgentInfo.capabilities` | `mirror_reviewer` | 这个 agent 被镜像时有能用的审查器（adapter 声明） |

| 方法 | 方向 | 说明 |
|---|---|---|
| `mirror.link_set` | C→D | B 上：`{ node_id, trust_reviewer, confirm? }` → `MirrorLink`。打开要主人确认（经 hub 调用带 `confirm`，B 的节点口令），关掉不用。只由人调用。成功后发 `mirror.changed` |

安全事件另多两种，都在 B 上：`mirror_target_trust_on` / `mirror_target_trust_off`。

### 5.11 流程（[ADR-82](decisions.md#adr-82-流程块结构的多-agent-编排由人保存daemon-确定性执行)）

流程是由人保存的一份定义，说明一个清单项要经过哪些步骤、由哪个 agent 做、什么条件下重复；规格见 [spec/daemon.md § 30](spec/daemon.md#30-流程)。支持定义、运行和人的控制的节点公布 `node.info.capabilities.flow = true`；缺省读作 false。另公布 `capabilities.flow_routing = true` 的节点支持 `choice` 构件、`check` 和 `judge` 步骤、`gate` 的 `question` 形式、`flow.draft` 和 `flow.checks`；没有它的节点保存和开始含有这几样的定义时回 `unsupported`。另公布 `capabilities.flow_parallel = true` 的节点支持 `parallel` 构件、`map` 的 `parallel` / `resolve` 字段、合并（`FlowRun.lanes`、`FlowExec.lane` / `merge`）和 `merge_conflict` 的恢复（[spec/daemon.md § 30.21](spec/daemon.md#3021-并行)）；没有它的节点拒绝 `parallel`，但会忽略 `map` 的那两个字段、按串行跑，客户端按能力位才提供它们。流程的 `name`、`title`、`label`、`prompt`、`note`、`question` 是用户内容，和会话内容一样只在 E2E 通道里走。另公布 `capabilities.flow_follow_up = true` 的节点把运行结束之后在它主线会话里做的工作算进清单项的 `activity`，其中正常结束的轮记成带 `run_id` 的 `result`（[spec/daemon.md § 30.11](spec/daemon.md#3011-清单项会话和通知)）；缺省读作 false：结束了的运行一直是 `review`。另公布 `capabilities.flow_rework = true` 的节点认 `flow.start` 的 `rework`：对一次 `done` 的运行的交付提出修改，从交付的提交开一次新的运行（[spec/daemon.md § 30.6](spec/daemon.md#306-开始运行)「返工」）；缺省读作 false，这样的节点会忽略 `rework`、当作普通的开始。

| 方法 | 方向 | 说明 |
|---|---|---|
| `flow.list` | C→D | `{}` → `{ flows: [FlowSummary] }`：内置模板在前，人保存的按 `updated_ms` 从新到旧。`FlowSummary` 是 `Flow` 去掉 `body`，`roles` 只留各角色的 `label`。库里读不出来的一行也列出来（存着的定义解析不出来：只有 `id`、名字和时间是真的，`format` 是 0，`roles` 为空，`errors` 里一条 `format`），可以删掉或用同一个 `id` 覆盖 |
| `flow.get` | C→D | `{ id }` → `Flow`。`id` 既不是 `builtin:` 开头也不是小写带连字符的 UUID → `invalid`；不存在 → `not_found` |
| `flow.validate` | C→D | `{ flow }` → `{ errors: [FlowIssue], warnings: [FlowIssue], bounds? }`：只校验，不保存；有错误时没有 `bounds`。`flow.id` 可以缺省 |
| `flow.put` | C→D | `{ flow, if_updated_ms? }` → `Flow`：按 `flow.id`（客户端生成的小写带连字符 UUID）新建或整份替换；只由人调用，自报 `mcp` 的连接 → `forbidden`（最先检查）。有校验错误 → `invalid`（`data.field = "flow"`，`data.reason` 是第一个问题的 `code`，`data.issues` 是全部），第一个问题是 `unsupported` 时错误码也是 `unsupported`。`builtin:` 的 `id` → `forbidden`（`data.reason = "builtin"`）。`if_updated_ms` 对不上 → `invalid`（`data.reason = "changed"`，`data.updated_ms` 是现在的值），给了而流程不存在 → `not_found`。人保存的流程最多 100 份（`invalid`，`data.field = "flows"`，`data.reason = "too_many"`）。没有变化的保存是空操作 |
| `flow.delete` | C→D | `{ id }` → `{}`；只由人调用。内置的 → `forbidden`（`data.reason = "builtin"`）；`id` 不是小写带连字符的 UUID → `invalid`；不存在 → `not_found` |
| `flow.changed` | D→C notification | `{ id, flow?: FlowSummary, deleted }`：保存、删除之后发给所有在线客户端；Twin 设备收不到 |
| `flow.start` | C→D | `{ todo_id, flow_id, run_id?, project?, base?, roles?, checks?, limits?, origin_session?, rework?: { run_id, sha, note } }` → `{ run: FlowRun, todo: Todo }`（`rework` 要 `capabilities.flow_rework`，和 `base`、`origin_session` 不能同时给（`data.reason = "rework"`）；新的运行带 `FlowRun.rework { run_id, sha, origin_sha }`。拒绝的 `data.field` 是 `rework.run_id`（`format` / `not_found` / `not_done`）、`rework.sha`（`format` / `moved`（带 `data.head`）/ `dirty` / `worktree` / `gone`）、`rework.note`（`empty` / `too_long`）、`base` 或 `project`（`rework`）；较早那次运行的会话还在干活是 `busy`（`data.reason = "flow_run"`，带 `data.run_id`）。`checks: { [步骤 id]: { node, project } }` 把这个 `check` 步骤放到节点 `node` 的项目上执行，要 `capabilities.flow_remote_check`；拒绝的 `data.reason` 是 `not_linked`、`out_of_scope`，节点不在线是 `agent_unavailable`，`data.field` 是 `checks.<步骤 id>`，[spec/daemon.md § 30.22](spec/daemon.md#3022-远程检查)）：在一个清单项上开始一次运行；由人调用，或者由会话里的 agent 替在那个会话里发消息的人调用（`origin_session`，检查和 `todo.dispatch` 的相同，[spec/daemon.md § 22.9](spec/daemon.md#229-会话里的-agent-替用户派发开始运行)）。检查的顺序和每一种拒绝见 [spec/daemon.md § 30.6](spec/daemon.md#306-开始运行)（清单项的状态不允许时是 `invalid`，`data.field = "todo_id"`，`data.reason` 是 `twin_source` / `closed` / `repeat_template` / `run_active`（另带 `data.run_id`）/ `too_many_runs`）。`run_id` 按它幂等 |
| `flow.runs` | C→D | `{ todo_id?, active_only?, limit?, before_ms? }` → `{ runs: [FlowRun], has_more }`：按 `started_ms` 从新到旧，`limit` 缺省 50、上限 200 |
| `flow.run_get` | C→D | `{ id, after_seq? }` → `{ run: FlowRun, flow: Flow, execs: [FlowExec], has_more, goal?: FlowGoal, rework_note? }`：`flow` 是开始时的快照，之后改流程不影响它；`goal` 是开始时清单项的 `{ title, body }`，运行一直用它，没记下的旧运行不带；`rework_note` 是返工运行里人写的要改什么，别的运行不带 |
| `flow.run_pause` | C→D | `{ id }` → `FlowRun`；只由人调用。运行须是 `running`（否则 `invalid`，`data.reason = "not_running"`）。已经在跑的 turn 继续 |
| `flow.run_resume` | C→D | `{ id, limits?, clear?, loop?, merge? }` → 写入的 `FlowRun`；只由人调用。运行须是 `paused`（否则 `invalid`，`data.reason = "not_paused"`）。`limits` 接受 `max_dispatches?` 和 `deadline_ms?`，`clear` 接受 `["deadline_ms"]`，`loop` 是 `again` 或 `proceed`，`merge` 是 `{ action: agent \| resolved \| drop, role? }`（只用于 `merge_conflict`）。各原因所需的参数见 [spec/daemon.md § 30.10](spec/daemon.md#3010-上限暂停和恢复) |
| `flow.gate_answer` | C→D | `{ run_id, seq, decision: approve \| stop, approved?, choice?, answer? }` → `FlowRun`；只由人调用。放行 `review` 时须提供符合列表声明的 `approved`；放行 `question` 时，声明了选项的须带 `choice`（某个选项的 `value`），`answer` 是人写的回答（≤ 4 KiB，没有选项时必填）；别的形式带了这些字段 → `invalid`（`data.field` 是带了的那个）。重复答复或对错序号答复返回 `invalid`（`data.reason = "not_waiting"`）。见 [spec/daemon.md § 30.9](spec/daemon.md#309-gate-步骤) |
| `flow.draft` | C→D | `{ description, project? }` → `{ flow?: Flow, errors: [FlowIssue], warnings: [FlowIssue], bounds?, error?: JudgeError }`；只由人调用。用判断后端的 `flow` 位置按一句话的描述起草一份定义，校验之后返回，**不保存**；返回的 `flow` 没有 `id`。同步等到调用结束（最长是后端时限的两倍），客户端要给这个请求更长的时限。没配后端、有别的判断调用在进行、今天的次数用完 → `invalid`（`data.reason` 是 `not_configured` / `busy` / `budget`，后者带 `data.used`、`data.limit`）。调用出错或回答解析不出定义时没有 `flow`，`error` 是判断后端的错误。见 [spec/daemon.md § 30.20](spec/daemon.md#3020-起草) |
| `flow.checks` | C→D | `{ project? }` → `{ checks: [FlowCheck] }`：机器上定义的检查命令，给了 `project` 只列这个项目的。`FlowCheck { project, name, command: [string], timeout_ms, updated_ms }`。只读；定义和删除只在节点的本机通道上（`anycon flow check set` / `rm`），经 hub 的连接没有对应的方法。见 [spec/daemon.md § 30.18](spec/daemon.md#3018-check-步骤) |
| `flow.run_cancel` | C→D | `{ id }` → `FlowRun`；只由人调用。已经结束的 → `invalid`（`data.reason = "finished"`） |
| `flow.config_get` | C→D | `{}` → `{ config: { paused, daily_dispatches, max_sessions }, today: { dispatches }, active_sessions }` |
| `flow.config_set` | C→D | `{ paused?, daily_dispatches?, max_sessions? }` → 同 `flow.config_get`；只由人调用 |
| `flow.run_changed` | D→C notification | `{ run: FlowRun }`：运行开始、状态变了、被取消 |
| `flow.run_exec` | D→C notification | `{ run_id, exec: FlowExec }`：多了一条执行，或者一条执行变了（开了会话、结束了）；客户端按 `(run_id, exec.seq)` 整条替换。Twin 设备收不到（`outputs`、`report`、`draft` 是 agent 写的内容） |
| `flow.config_changed` | D→C notification | `{ config }` |

`Flow { id, name, format: 1, builtin, roles: { [name]: FlowRole }, body: [FlowNode], created_ms, updated_ms, bounds: { max_dispatches, max_parallel, max_judge_calls }, warnings?: [FlowIssue], errors?: [FlowIssue] }`（`max_judge_calls` 缺省读作 0）。`bounds`、`warnings` 和 `errors` 由 daemon 算，请求里带了也忽略；`errors` 不为空表示这份存着的流程按现在的规则已经不合格，不能用来开始运行。`FlowNode` 按 `kind` 分：`agent`（步骤：`role`、`prompt`、`inputs?`、`outputs?`、`changes?`、`retries?`）、`gate`（`form: confirm | review | question`、`of?`、`note?`、`options?: [{ value, label? }]`）、`check`（`name`：机器上定义的检查命令的名字）、`judge`（`question`、`inputs?`、`values`、`retries?`）、`loop`（`max`、`until`、`body`）、`map`（`over`、`max`、`body`）、`choice`（`branches: [{ title?, when: FlowCond, body }]`、`otherwise?`）。`FlowIssue { node?, code, field? }`。字段的含义、取值范围、校验规则和各个问题代码见 [spec/daemon.md § 30.2](spec/daemon.md#302-flow) 和 [§ 30.3](spec/daemon.md#303-校验引用和最坏次数)。

`FlowRun` 和 `FlowExec`（一次运行和其中的一次执行）的字段见 [spec/daemon.md § 30.5](spec/daemon.md#305-flowrun-和-flowexec)。`FlowExec` 的 `outputs`、`report`、`draft` 是 agent 写的，按会话内容对待；`check` 执行的 `outputs` 是 `{ result: pass | fail, output }`（命令输出的末尾），`judge` 执行的是 `{ value, reason }`（模型写的），`question` 形式的 `gate` 的是 `{ choice?, answer }`（人写的）。`choice` 的执行带 `branch`：走了第几个分支（从 1 起，0 是 `otherwise`）。`FlowRun.hold` 多一个取值 `judge`，`pause.reason` 另有取值 `check`、`judge`（[spec/daemon.md § 30.18](spec/daemon.md#3018-check-步骤)、[§ 30.19](spec/daemon.md#3019-judge-步骤)）、`agent_unavailable`（镜像 agent 担任角色时，[§ 30.16](spec/daemon.md#3016-镜像-agent-担任角色)）和 `node_unavailable`（执行检查的节点不在线或拒绝了，`pause.detail` 是 `offline`、`refused`，[§ 30.22](spec/daemon.md#3022-远程检查)）。放到别的节点上的 `check`：`FlowRun.checks?` 是开始时定下的 `{ [步骤 id]: { node, project } }`，那次执行的 `FlowExec.remote_node` 是执行它的节点 id（`node` 仍是步骤 id）。`Todo` 多一个 `runs`（这一项上开始过的运行），「经过」多四种事件 `flow_started` / `flow_waiting` / `flow_resumed` / `flow_finished`，都不含会话内容；客户端遇到不认识的事件种类照常忽略。一项有没结束的运行时，不能把它交给 Twin（`todo.update { handler: twin }` → `invalid`，`data.reason = "run_active"`）；关闭或删除这一项会先取消它的运行，除非请求带的 `if_active_run` 不同意（§ 5 的 `todo.update`）。

`kind`、输出的 `type`、`form`、`op`、`changes`、`code`、`hold`、`pause.reason` 之后会多出新的取值。更新的 daemon 发来的、旧客户端不认识的取值，在线路上是它原来的字符串：客户端要放在缺省分支里处理（显示成「这个版本看不懂的步骤」），不能因此解析失败。daemon 在保存时拒绝它自己不认识的取值。

## 6. 会话事件

`session.event` 的 payload：

```
SessionEvent {
  session_id: string
  seq:        u64          // 会话内单调递增，持久化，用于增量拉取
  ts_ms:      timestamp    // 毫秒
  turn_id?:   u64          // 事件所属的 turn（daemon 填）
  event:      Event
}

Event =
  | { type: "user_message",     message_id, content, by_device, attachments? }   // 用户消息也进事件流，历史回放才完整；attachments 是 [AttachmentRef]（§ 5.6），以 daemon 的记录为准
  | { type: "turn_start",       turn_id, message_id }         // message_id 为空串 = agent 自己开始的 turn（后台任务结束后），没有用户消息（daemon.md § 7.5）
  | { type: "text_delta",       text }                        // 流式文本
  | { type: "text_done" }
  | { type: "thinking_delta",   text }                        // text 可为空串
  | { type: "thinking_done",    duration_ms }
  | { type: "tool_call",        id, name, category, title, input, detail?, parent_id? }   // detail 按 category 归一化；parent_id 见下
  | { type: "tool_output_delta", id, text }                  // 命令输出流式，agent 支持才有
  | { type: "tool_result",      id, output, is_error, detail? }   // output 超过 64 KiB 时被截断，见 spec/daemon.md § 8.2
  | { type: "plan",             entries: [ { content, status } ] }
  | { type: "file_changed",     path, kind: created | modified | deleted }
  | { type: "permission",       request_id, kind, title, detail, options: [ { id, label, kind } ], expires_at_ms? }   // 同时也发 permission.request
  | { type: "permission_resolved", request_id, option_id?, by_device, answers?, message? }   // 问答类答复可以没有 option_id；answers / message 是设备答复时带的，daemon 自己答复的没有
  | { type: "turn_done",        turn_id, reason, usage? }
  | { type: "status",           state: queued | starting | running | waiting_permission | idle | ended | error | interrupted,
                                position?, queued_messages? }
  | { type: "settings_changed", settings }
  | { type: "title_changed",    title }
  | { type: "git",              action, branch, base?, count?, files?, note? }   // daemon 自己做的 git 操作（ADR-34）：worktree_created / worktree_failed / worktree_removed / worktree_kept / worktree_restored / worktree_missing / sync_up_to_date / sync_merged / sync_conflicts / sync_aborted；worktree_removed 的 note 是 branch_deleted | branch_kept，其他动作的 note 是英文说明
  | { type: "error",            code, message, recoverable, resets_at_ms?, limit_scope? }   // 限额类错误带恢复时间和范围；见下
  | { type: "task",             id, kind, tool_id?, title, status, usage?, last_tool?, summary?, phases?, agents? }   // 后台任务的状态快照，同一个 id 的后一条整条取代前一条；见下
  | { type: "notice",           code, level: info | warning, message, model_from?, model_to?, resets_at_ms? }      // agent 给用户的提示，不是错误；见下
  | { type: "activity",         state: none | retrying | compacting, attempt?, max_attempts?, delay_ms?, reason? }  // turn 进行中的临时状态；见下
  | { type: "rewind",           message_id, to_seq, turn_seq?, scope, message_count }
  | { type: "message_delivery", message_id, state: uncertain }   // 这条用户消息可能没有送达；见下
  | { type: "agent_input",      kind, text, message_ids?, request_id?, truncated? }   // anycon 写的、交给了 agent 的文字的原文；见下
```

`tool_call.category` 取 `shell | file_edit | file_read | search | web | subagent | mcp | other`，各 agent 工具名到 category 的映射见 [spec/daemon.md § 8](spec/daemon.md#8-事件翻译)。adapter 的职责就是把各 agent 的原生事件翻译成这个集合。

子 agent 内部的调用带 `tool_call.parent_id`：启动这个子 agent 的那次调用（`category = subagent`）的 `id`，子 agent 再启动子 agent 时一层层指上去；主 agent 自己的调用不带。后台启动的子 agent 和转到后台的命令（Claude Code Bash 的 `run_in_background`），调用会马上返回，这条 `tool_result` 带 `detail.background = true`；任务结束时同一个 `id` 再来一条 `tool_result`（不带这个标记），取代前一条。后台命令结束的那条，`output` 是 agent 给的一句总结，能取到退出码时带 `detail.exit_code`，退出码非 0 算 `is_error`。子 agent 结束的那条 `tool_result` 可以带 `detail.total_tokens`：agent 报的这个子 agent 一共用掉的 token，`turn_done.usage` 不含这部分。

**`task`：后台任务的状态快照。** workflow、后台子 agent、后台命令的进度不是 `tool_call` / `tool_result` 能表达的（调用早就返回了，任务还在跑），所以单独成一类事件。

- 每条是**整条快照**，不是增量：同一个 `id`（agent 给任务的 id，会话内唯一）的后一条整条取代前一条，客户端按 `id` 只留最新的；漏掉中间的快照不影响正确性。
- `kind`：`workflow`（多阶段、多 agent，带 `phases` 和 `agents`）、`subagent`、`shell`、`other`。`status`：`running`，终态 `completed` / `failed` / `cancelled`。终态只说明「这一刻不在跑」：Claude Code 的任务进入终态后不再变化，但 Codex 的子 agent 是一个可以再收到输入的 thread，`completed` 之后收到新输入、开始新 turn 会回到 `running`（同一个 `id` 的又一条快照）。客户端始终以最新的一条为准，不要把终态当成最终状态。
- `tool_id` 是启动这个任务的 `tool_call` 的 `id`；客户端据此把进度挂在那个工具块上，对不上（调用不在已加载的历史里）就单独成块。
- `usage { total_tokens?, tool_calls?, duration_ms? }` 是整个任务的用量；`last_tool` 是最近一次调用的工具名；`summary` 是 agent 给的进度 / 结果摘要。
- `phases[] { index, title }` 和 `agents[]` 只有 workflow 才有。`agents[]` 的每项：`index`、`label`、`state`（`queued` / `running` / `done` / `failed` / `skipped`）、`phase_index?`、`model?`、`tokens?`、`tool_calls?`、`duration_ms?`、`last_tool?`、`error?`、`attempt?`（第几次尝试）、`cached?`（结果来自缓存）。
- daemon 对同一个任务的快照节流（至多每秒一条，状态变化不受节流）；agent 进程退出时还没收尾的任务各补一条 `cancelled`（[spec/daemon.md § 8.3](spec/daemon.md#83-task--notice--activity)）。快照的大小上限见 [spec/daemon.md § 8.2](spec/daemon.md#82-事件大小上限)。

**`agent_input`：anycon 写的、交给了 agent 的文字。** 用户消息之外，anycon 自己拼出来、进了 agent 输入的文字，交出去之后原样记一条，用户据此读到 agent 实际收到的那一份（[ADR-90](decisions.md#adr-90-anycon-不往会话里悄悄加提示词)；每一种的原文和条件登记在 [spec/daemon.md § 31](spec/daemon.md#31-anycon-写给-agent-的文字)）。

- `kind`：`attachments`（落到工作目录的附件的路径清单，接在消息文字后面）、`merged`（几条排队的消息合成一条之后的全文，带时间和分隔）、`permission_reply`（拒绝一个权限请求时带给 agent 的话，用户自己没写理由时才有）、`instructions_changed`（Codex：会话的附加说明变了的那条通知）、`mirror_instructions`（镜像会话的说明）、`mirror_tools`（镜像会话的工作区工具的名字、说明和输入 schema）、`mirror_reviewer`（镜像会话 `auto` 模式下给 agent 自己的审查器的说明）。以后会加新的种类：不认识的 `kind` 照样显示 `text`。
- `text` 是原文。超过 64 KiB 时只有开头，末尾是 `…`，并带 `truncated: true`。
- `message_ids`：这段文字属于哪几条用户消息（`attachments`、`merged`）；`request_id`：属于哪个权限请求（`permission_reply`；镜像会话里有的请求不进历史，这时对不上）。
- 它不是 agent 的输出：不算 turn 的内容，不触发通知。镜像会话里 `mirror_instructions`、`mirror_reviewer`、`instructions_changed`、`permission_reply` 是 agent 所在的节点报告的，项目所在的节点核实不了。
- 旧节点不发这个事件；旧客户端把它当不认识的事件略过。

**`notice`：给用户的提示。** 不是错误，不影响 turn，也不触发推送通知。客户端认识 `code` 时用自己的文案（可本地化），`message` 作为补充原文；不认识的 `code` 按 `level` 显示 `message`。`message` 是 agent 给的原文（通常是英文），可以是空串；`command_output` 的 `message` 是本地命令的输出，可能多行。`code` 的稳定取值：

| code | level | 含义 | 专有字段 |
|---|---|---|---|
| `model_fallback` | warning | 模型被换了（过载、拒绝、需要同意…） | `model_from`、`model_to` |
| `context_compacted` | info | 上下文被压缩了（`message` 里可能带压缩前后的 token 数） | |
| `rate_limit` | warning | 触到了用量限额 | `resets_at_ms`（恢复时间） |
| `command_output` | info | `/context`、`/cost` 这类本地命令的输出 | |
| `agent_notice` | info / warning | agent 自己的通知 / 提示 | |
| `config_warning` | warning | 配置有问题 | |
| `deprecation` | warning | 用到了即将废弃的功能 | |
| `mcp_server_failed` | warning | 某个 MCP server 启动失败 | |
| `permission_denied` | info | 工具调用被权限规则拒绝（`message` 是原因） | |
| `auto_review` | warning | 自动审批被拒绝（`message` 是审查理由） | |
| `hook_failed` | warning | hook 失败或阻止了操作 | |
| `fast_mode_off` | warning | 会话开着 fast mode，但它没有生效（`message` 是原因）；下面两种情况各有自己的 code | |
| `fast_mode_extra_usage` | warning | 同上，原因是账号没有开启额外用量（usage credits） | |
| `fast_mode_unsupported` | warning | 同上，agent 没有给出原因，当前模型可能不支持 | |
| `fast_mode_cooldown` | info | fast mode 达到速率限制，暂停中，会自动恢复 | |
| `agent_disconnected` | warning | agent 所在的节点离线了（镜像：连接断开或连不上）；会话变成 `interrupted`，下一条消息走续接 | |
| `agent_unavailable` | warning | agent 现在用不了，不是暂时离线（镜像：这台节点关掉了使用别的节点的 agent，或者 agent 所在的节点吊销 / 拒绝了这台节点的镜像设备）；会话变成 `interrupted`，要等 agent 重新可用（重新打开开关、重新建立连接） | |

新增 `code` 不算协议变更：不认识的客户端按 `level` 显示 `message`。`notice` 单独成一类，没有复用 `recoverable = true` 的 `error`：那一类的语义是「这个 turn 出了问题」，客户端会按错误样式显示、可能带「重试」，而这里的提示（上下文压缩、换模型）没有出问题。

**`error`：限额类的 `code`。** 用户碰到限额时该做的事不同（等到某个时间点、稍后重试、和自己的额度无关、去改设置），所以按上游给的信号拆成四个码，不再共用一个 `rate_limited`。每个码都对应 adapter 实际收到的上游信号；上游没有给出的信号就没有对应的码。`recoverable` 对这四个码都是 `true`：会话本身没坏，等一等或改完设置之后再发消息就能继续（`false` 留给 `auth_failed` 这类要先修好登录的错误）。

| code | 含义 | 上游信号 | 恢复时间 `resets_at_ms` |
|---|---|---|---|
| `usage_limit` | 账号的用量 / 额度已达上限（套餐的会话 / 周 / 按模型窗口、用量额度的花费上限；Codex 的 `usageLimitExceeded` 还包括 API key 的计费额度用完，那种情况不会自己恢复；Codex 0.172 起把 API key / 项目 / 组织的花费上限单独报出来，0.179 起还有网关的） | Codex `codexErrorInfo = usageLimitExceeded`、`apiKeySpendLimitExceeded`、`projectSpendLimitExceeded`、`organizationSpendLimitExceeded`、`gatewaySpendLimitExceeded`；Claude Code：首选 turn 里带 `api_error = usage_limit_reached` 的 API 错误消息（`@internal` 字段，上游说明只有账号自己的用量限额才带它），回退是 429 的 `result` 且最近一条 `rate_limit_event` 是 `rejected` | 上游给了才有：Codex 只对 `usageLimitExceeded` 取 `account/rateLimits/updated` 里已用满（`usedPercent ≥ 100`）、恢复时间还在未来的窗口，按计量桶选（见下）；Claude Code 取 `rate_limit_info.resetsAt`，已经过去的不带。没有就缺省，不估算 |
| `rate_limited` | 请求限流，稍后重试即可（旧 daemon 上，Codex 的用量耗尽等也还是这个码，所以文案保持中性） | Codex `rateLimitExceeded`、HTTP 429；Claude Code 的 `result` 是 429 且不满足上面的用量耗尽信号 | 不带 |
| `overloaded` | 上游容量问题，和自己的额度无关，稍后重试或换模型 | Codex `serverOverloaded`、`policyCapacityUnavailable`（按策略分到的容量暂时没有）、`flexUnavailable`（"Flex capacity unavailable."）；Claude Code `result.api_error_status = 529` | 不带 |
| `budget_exceeded` | 会话的 token 预算用完了，要改 agent 自己的配置 | Codex `sessionBudgetExceeded`（会话共享的 token 预算；Claude Code 的 `error_max_budget_usd` 没有 `error` 事件，只有 `turn_done { reason: budget }`） | 不带 |

Claude Code 的 `result.terminal_reason` 为 `blocking_limit`、`prompt_too_long`、`rapid_refill_breaker`（上游同一个 case，"Prompt is too long"）是**上下文超限**，不是用量耗尽，映射到已有的 `context_window_exceeded`（`recoverable = true`）。

**Codex 恢复时间按计量桶选**：Codex 有按模型的限额（`RateLimitSnapshot.normalModelSlug`），不同桶的恢复时间不能混在一起。先选 `normalModelSlug` 等于当前会话模型的已满的桶；没有就看是否只有**一个**桶已满，是就用它；仍有歧义就不带。同一个桶里 `primary` / `secondary` 都满了取最晚的恢复时间（得全部恢复才能接着用）。adapter 不读 `account/rateLimits/read` 的基线，新进程第一个 turn 就撞限额时可能还没收到过用量通知，拿不到恢复时间。

`limit_scope`（`account` \| `model`）只用于 `usage_limit`：上游明确给出限额类型时才有。Claude Code 的 `rateLimitType` 里 `seven_day_opus`、`seven_day_sonnet` 是单个模型系列的窗口 → `model`（换个模型可以接着用），`five_hour`、`seven_day`、`seven_day_overage_included`、`overage` 是账号级的 → `account`；不认识的类型不报。Claude Code 的限额状态只认最近一条 `rate_limit_event`（上游同一时刻只有一个起限制作用的窗口），`allowed` / `allowed_warning` 会清掉它。Codex 的错误和用量通知里没有可靠的范围信息，所以不带。

兼容：这些都是 `error` 上新增的可选字段和新的 `code` 取值，不改变线路格式。不认识这些码的老客户端按 `message` 显示（Web 的错误卡片对不认识的码就是这个行为）；老 daemon 写下的历史事件里，用量耗尽仍然是 `rate_limited`，Claude Code 的上下文超限仍然是 `agent_error`。daemon 对这几个码没有特殊处理：原样透传，不因为限额自动重试或排队。

**`activity`：turn 进行中的临时状态。** agent 在做「非输出」的事时发：`retrying`（正在重试一次失败的 API 请求，`attempt` / `max_attempts` / `delay_ms`（距下一次重试）/ `reason`（错误摘要，如 `529 overloaded_error`））、`compacting`（正在压缩上下文）。客户端在 turn 进行中把它显示成一条临时状态，**收到任何内容事件（`text_delta`、`thinking_delta`、`tool_call`、`tool_result`…）、`turn_done` 或 `state = none` 时清掉**。它不进消息流的持久内容；历史回放时只需要看最后一条之后有没有内容事件。

**`rewind`：** 对话范围对用户消息覆盖 `[to_seq, seq)`，对其它事件覆盖 `[turn_seq, seq)`。旧事件省略 `turn_seq` 时取 `to_seq`。客户端按这两个起点折叠，保留原事件、用量和搜索索引。文件范围只显示恢复标记。支持新事件的客户端在 `session.watch` 和 `session.history` 传 `rewind_events: true`。缺省以同序号、同时间的 `notice { code: session_rewind, level: info }` 回退，以便旧客户端仍可解析整页和维护游标。新客户端忽略未识别的事件或范围值，继续读后续事件。

**`message_delivery`：用户消息的送达状态。** daemon 无法确认一条已接受的消息是否被 agent 读到，又无法继续派发时，为该消息追加一条 `message_delivery { message_id, state: "uncertain" }`。它可以在 turn 收尾、清空队列、关闭或启动恢复时出现。客户端按 `message_id` 显示「可能没有送达」并提供「重发」，用新的 `message_id` 发同样的内容和已有的附件引用。agent 可能已经读到原消息，重发由用户决定。客户端把不认识的 `state` 当作没有标记。标记是持久事件，规则见 [spec/daemon.md § 7.5](spec/daemon.md#75-turn-与消息合并)。

**`turn_done.usage` 的上下文字段**：`context_window`（模型的上下文窗口大小）和 `context_tokens`（turn 结束时上下文已经占用的 token，即最近一次模型请求的输入加缓存读写）。`input_tokens` 等是累计用量，`context_tokens` 是「此刻窗口里有多少」，客户端拿它们算占用比例；agent 不报就缺省。

**`turn_done.usage.limits`：账号的用量窗口。** agent 报过套餐的用量窗口（5 小时、一周、按模型的周窗口…）时，turn 结束带上它们此刻的占用：`limits: [{ window_minutes?, used_percent, resets_at_ms?, model? }]`。`window_minutes` 是窗口长度（300 = 5 小时，10080 = 一周），`used_percent` 是已用的百分比（四舍五入，上游报的超过 100 时照报），`resets_at_ms` 是窗口恢复的时间，`model` 只在窗口是对某个模型（或模型系列）计的时候有，缺省是账号级的窗口；上游没给的字段缺省，adapter 不估算。顺序是先账号级的、后按模型的，短窗口在前。这是**账号**的状态，不是这个会话的：同一个账号的其它会话（和 anycon 之外的使用）也在消耗它，所以它只说明「这个 turn 结束时是多少」，客户端显示时要把恢复时间已过的窗口去掉。要显示「现在是多少」用 `agent.usage`。字段可选、缺省为空数组（不上线路）：API key 登录、ACP agent 等没有这些窗口的情况不带；老客户端忽略它。各 agent 的来源见 [spec/daemon.md § 8.3](spec/daemon.md#83-task--notice--activity)。

**`Question.optional`**：`kind = question` 的一道题可以不答（默认 `false` = 必答，所以 AskUserQuestion 这类每题都要答的请求不变）。MCP elicitation 表单里 schema 没列进 `required` 的属性就是 `optional`：客户端允许留空提交，`permission.respond` 的 `answers` 里没有这一题；adapter 把没答的可选项从 `content` 里省略，必答的题缺答案仍然不行。

**`permission.detail.url`**：`kind = other` 的请求可以带一个要用户在浏览器里打开的链接（MCP server 的 URL 模式 elicitation：先去那个页面完成登录 / 授权，再回来确认）。只会是 `http` / `https`；客户端显示完整 URL，只对这两种协议提供「打开」入口。

错误响应统一为 JSON-RPC error，`data` 里带稳定的 `code`（snake_case）供客户端 i18n：`invalid`、`invalid_settings`（`data.field` 指出字段，如 `mode`、`env.BASH_ENV`）、`agent_unavailable`（`data.reason`）、`node_busy`、`busy`、`already_resolved`、`exists`、`not_found`、`forbidden`、`unsupported`、`protocol_mismatch`、`internal`。完整枚举见 `crates/protocol/src/error.rs`。

## 7. 对端离线

### 7.1 默认行为：hub 不排队

hub 默认**不暂存任何信封**。目标设备无活跃连接时，`data` 信封被丢弃，hub 向发送方回 `control.undeliverable { to, seq }`。

客户端侧：

- 收到 `peer_offline` 后，UI 明确显示节点离线，输入框提示但不禁用
- 用户此时发出的消息**留在客户端本地**，标记为「未发送」，可编辑可删除
- 收到 `peer_online` 后，客户端按顺序重发本地未发送的消息
- 节点离线时不发起 `blob.put_begin`——它需要 daemon 答复（Web 在节点不在线时不让添加附件）

这样 hub 不暂存任何消息字节；代价是手机发完锁屏后，要等下次打开客户端且节点在线时消息才会送出。

客户端离线时 daemon 有事件：daemon 本地持久化，客户端回来用 `session.history` 拉，任何情况下都不需要 hub 为客户端排队。

### 7.2 可选：hub 离线队列

hub 管理员可开启（`ANYCON_QUEUE_ENABLED=true`）。开启后：

- hub 对每个目标设备维护一个 `data` 信封队列，目标无连接时入队而不是回 `undeliverable`
- 限制：条数、总字节、TTL，任一超限则丢弃最旧的并向发送方发 `control.queue_overflow`
- 客户端可用 `control.queue_drop { seq }` 撤回自己排队中的信封
- 目标上线后，hub 按入队顺序推送，然后才转发实时帧
- 客户端 UI 把未送达的消息标记为「排队中」而非「未发送」

队列只为扛**短暂中断**（Mac 睡眠唤醒、几分钟断网），限制故意很小。

### 7.3 daemon 侧：突发消息合并

无论消息来自 hub 队列的集中推送还是客户端的本地重发，daemon 都可能在短时间内收到同一会话的多条 `session.send`。在 agent 开始处理第一条之前到达的后续消息**合并为一个 turn**：各条内容按顺序拼接（带分隔和时间戳）成一条用户消息，agent 读完全部上下文后响应一次。

原因：逐条喂给 agent 会产生 N 个 turn 的 token 开销，而且「先做 X」「算了不做 X」这种序列会被真的执行一遍。合并后 agent 看到的是完整语境，自然处理撤回和重复发送。

`permission.respond`、`session.cancel`、`workspace.*` 等不触发 agent turn 的消息按原顺序逐条处理，不合并。例外：又慢又不依赖顺序的只读 / 自带互斥的方法各自并发，不占同一客户端的串行队列——`mirror.spawn`、`mirror.shutdown`、`mirror.forget`（同一个运行上的先后由运行自己的锁保证；它们的应答可能晚于同一条连接上之后发的请求的应答）、`agent.list { refresh }`、`agent.diagnose`、`node.doctor`、`session.git_status`、`session.diff`、`session.sync_base`（和 `send` 靠会话的「忙」标记互斥）、`workspace.list`（冷缓存最多等 3 秒）、`workspace.branches`、`workspace.worktrees`（`gh` 最长 20 秒、fetch 最长 120 秒，不能堵住同一客户端的 `permission.respond`）。

`session.import_list` 和 `session.import` 也并发执行，同一连接仍可回复审批或向其它会话发送消息。

## 8. 控制消息（hub ↔ 设备）

`kind = control` 的信封由 hub 处理，不转发。设备发给 hub 的控制帧 `from` 为空串；hub 发给设备的控制帧 `to` 是该设备的 id。`auth.protocol_version` 和 hub 的协议版本最多差 1，否则 `auth_fail { version }`。

| 消息 | 方向 | 说明 |
|---|---|---|
| `auth` | 设备→hub | 连接后第一帧：`{ device_token?, protocol_version, client, preview_token? }`，`device_token` 为空 = 还没有身份的临时连接；带 `preview_token` 的是预览连接（§ 11.1，只在预览域名上接受） |
| `auth_ok` | hub→设备 | `{ device_id, server_time_ms, peers_online, quota?, ping? }`。`ping` 为 `true` 表示这个 hub 会回应 `ping`（见下）；旧 hub 没有这个字段，读成 `false`。`quota` 只在 `multi` 里对永久连接带：`{ devices, devices_max, daemons, daemons_max, connections, connections_max }`，是账号此刻的设备数、daemon 数、在线连接数（含这一条）和各自的上限；`single`、临时连接和预览连接没有 |
| `auth_fail` | hub→设备 | `{ reason: invalid \| revoked \| version \| quota \| protocol \| suspended }`，随后 hub 关闭连接。`quota`：账号的在线连接数已到上限（`multi`，[spec/hub.md § 7.1](spec/hub.md#71-配额仅-multi)），关闭码 `1008`；预览连接则是账号的预览连接数到上限（§ 11.1）。`suspended`：设备所在的账号被 hub 的管理员停用（[spec/hub.md § 2.7](spec/hub.md#27-账号停用)），关闭码 `4006`；**不是终态**，客户端留着凭据、长退避，账号恢复后照常能连；已经在线的连接在停用那一刻直接以 `4006` 关闭，不先收 `auth_fail`。不认识的 `reason`（更新的 hub 加的）读成 `unknown`，按暂时连不上处理，不清凭据 |
| `pair_begin { match_id }` / `pair_registered { expires_at_ms }` / `pair_join { match_id }` / `pair_matched { peer, role }` / `pair_confirm { peer }` / `pair_done { peer, device_id?, device_token? }` / `pair_failed { reason }` | 见 §4.1 | `pair_failed.reason`：`not_found \| timeout \| peer_gone \| rate_limited \| quota \| forbidden`。`quota`（`multi`）：账号今天的配对次数用完了（`pair_begin` / `pair_join` 时），或这次配对要新建的设备会超出设备数 / daemon 数上限（两边 `pair_confirm` 之后，一台设备都不建） |
| `enroll_begin { node }` / `enroll_started { enroll_id, node, expires_at_ms }` / `enroll_request { enroll_id, peer, expires_at_ms }` / `enroll_cancel { enroll_id }` / `enroll_failed { enroll_id?, reason }` | 见 §4.4 | 账号内接入。`enroll_begin` 只能由本账号的正式设备或带账号登录态的临时连接发；`enroll_request` 是 hub 发给 daemon 的；收尾复用 `pair_confirm` / `pair_done`，收尾失败发 `enroll_failed`（不是 `pair_failed`）；`enroll_cancel` 一个不存在的会话得到 `not_found`（这条回执走每秒一条的共享预算，可能被丢）。客户端发 `enroll_begin` 后要有自己的超时（回执限频时同一秒的第二条会被丢）。`enroll_failed.reason`：`forbidden \| not_found \| offline \| rate_limited \| quota \| busy \| timeout \| peer_gone \| cancelled`。`quota`（`multi`）同上：`enroll_begin` 时每日次数用完，或收尾时设备数 / daemon 数超限 |
| `ping { id }` / `pong { id }` | 设备→hub / hub→设备 | 连接探测。浏览器发不了 WebSocket ping，Web 客户端用它确认到 hub 的连接还活着：hub 在同一条连接上回 `pong { id }`，`id` 原样回显（`id` 由发送方自己定，hub 不记）。认证之后的任何设备连接（永久、临时）都能发，计入每连接的控制消息限速；预览连接不处理。**只有 `auth_ok.ping` 为 `true` 时才能发**：旧 hub 会丢掉它不认识的控制消息（只记 debug 日志，不断开），永远等不到 `pong`。daemon 不发 `ping`（WebSocket ping/pong 已经覆盖它）、收到 `pong` 忽略。hub 只回显数字，不涉及任何会话内容。控制队列满时 `pong` 被丢，发送方按超时处理 |
| `revoke { device }` | 设备→hub | 删除某设备路由（需已配对关系） |
| `peer_online { device }` / `peer_offline { device }` | hub→设备 | 对端上下线（预览连接断开时 daemon 也收到 `peer_offline`） |
| `preview_peer { peer, label }` | hub→daemon | 本节点有一条预览连接接上来了（§ 11.1）。`peer` 是它的临时 id，`label` 是令牌绑定的 label；daemon 重连后对每条还在的预览连接再发一次 |
| `undeliverable { to, seq }` | hub→设备 | 对端离线且队列未开启，该信封已丢弃 |
| `dropped { seq, reason }` | hub→设备 | `reason: too_large \| not_paired \| rate_limited`。信封被 hub 丢弃；`too_large` 说明发送方没分片（bug），`not_paired` 说明 `(from, to)` 没有配对关系。`rate_limited` 在协议里有定义但 hub 不发（速率超限走 `backpressure` + `rate_limited`，不丢）。只发给已认证的发送方（含临时连接），限频，每连接每秒最多一条；收到它不要重发，重置该对端的传输 |
| `backpressure { to, seq }` | hub→设备 | `seq` 那封没有转发（目标发送缓冲满，或发送方超过速率预算）。`data` / `notify`：hub 把 `seq` 加进这对设备的被退回集合，之后只放行集合里最小的 `seq`，其余一律退回（§ 3.1 粘住规则）；发送方暂停、然后按升序原样重发所有被退回的 `seq`。`handshake` 被退回时不进集合，发送方按 `retry_after_ms` 延后再重新发起握手。不限频，每封被退回的信都有一条；这条回执本身发不出去（发送方不读 socket）时 hub 立即以 `4003` 断开它 |
| `rate_limited { retry_after_ms, to? }` | hub→设备 | 发送方超过速率预算；伴随 `backpressure` 出现。`to` 为空：每连接预算，**整条连接**暂停多久（取值 100 ms–30 s，默认预算下一般 1–2 秒）；`to` 有值：预览流量的账号预算（§ 11.5），只暂停发往这个对端的信封。回执本身限频（每秒至多一条）。「一直被限速退回、期间没有任何信封被转发」持续 10 秒会被以 `1008` 断开，老实按提示暂停再重发的发送方只会被匀速限流（[spec/hub.md § 3.4](spec/hub.md#34-速率)） |
| `queue_overflow { to, dropped_seqs }` | hub→设备 | 队列开启时，超限丢弃 |
| `queue_drop { seq }` | 设备→hub | 队列开启时，撤回自己排队中的信封 |
| `quota_update { quota }` | hub→设备 | 当前配额用量（`multi`），载荷同 `auth_ok.quota`。账号的设备被创建 / 吊销，或在线连接上线 / 下线时，发给该账号此刻在线的**其他**永久连接（刚认证的那条已在 `auth_ok` 里拿到）。每日配对次数不在里面，那一项用 HTTP 的 `GET /api/quota` 取（[spec/hub.md § 2.3](spec/hub.md#23-账号与设备-api)） |
| `rotate_token` / `token_rotated { device_token }` | 设备→hub / hub→设备 | 轮换设备 token。`rotate_token` 没有字段，只对**用当前设备 token 认证的永久连接**有效（临时连接、预览连接、以及宽限期里用上一个 token 连上来的连接发的被忽略）；hub 签发新的 32 字节随机 token，回 `token_rotated { device_token }`（只传这一次），原来的 token 再保留 60 秒。同一设备 1 分钟内最多轮换一次，多余的请求被忽略、**不回复**（没有失败回执，客户端靠超时判断）。收到 `token_rotated` 的客户端要先持久化新 token 再用它重连；回执丢了又用旧 token 重连的客户端不能再请求，宽限一过要重新配对。何时轮换是客户端的策略（默认 token 满 30 天，各客户端见 spec 里各自的章节）；规则细节和被别人抢先轮换的后果见 [spec/hub.md § 5](spec/hub.md#5-设备与设备-token) |

控制消息本身也计入每连接的发送缓冲上限；一个不读 socket 的连接即使只收控制消息，也会被以 `4003 slow_consumer` 断开。

## 9. 版本与兼容

- 外层信封带 `v` 字段，hub 和设备协商；外层极少改动
- 内层 JSON-RPC 的 `node.info` 返回 daemon 的协议版本和能力位图；客户端据此决定能用哪些方法
- hub（含 Web UI）和 anycon（daemon、CLI、SDK）各有版本号（[ADR-95](decisions.md#adr-95-hub-和-web-ui-单独编号单独发布)），两边的数字不能互相比较。能不能一起用，看三样：
  - **协议版本**：最多差 1，差得更多就拒绝连接
  - **最低节点版本**：每版 hub 写明（`crates/hub/Cargo.toml` 的 `min-node-version`，发布说明里也有）。更早的节点用不了这一版的 Web UI
  - **能力位图**：节点没有报告的功能，客户端不显示
- CLI、SDK 和 daemon 同号，兼容相邻一个 minor 版本
- CI 测两个方向：当次构建的 hub 和 Web UI，配最低支持的节点和最新发布的节点；当次构建的节点，配最新发布的 hub。都只跑基本流程。旧版 CLI、SDK 配新节点没有自动测试
- anycon 的 0.x 阶段不承诺兼容，每个 minor 可以 break

## 10. 类型生成

```
crates/protocol (Rust, schemars)
        │
        ▼
   schema/*.json  ──► packages/protocol  (TS: json-schema-to-typescript)
                 ──► sdk/python/anycon/_types.py  (pydantic: datamodel-code-generator；v0.1.x，目前未实现)
```

生成产物提交进仓库，CI 有一步 `just gen && git diff --exit-code`。

## 11. 预览隧道

[ADR-39](decisions.md#adr-39-预览-dev-servernoise-隧道里的端口转发)。浏览器预览 origin（`<label>.<预览域名>`）里的 service worker（下称 P）和 daemon（D）之间的一条独立 Noise 传输，把 P 拦下的 HTTP 请求和 WebSocket 转给 D 本机的 `127.0.0.1:<端口>`；目录预览（[ADR-62](decisions.md#adr-62-消息里的本地文件链接在应用内打开html-报告经预览隧道按项目目录提供)）的票据则由 D 自己用目录里的文件回答（[spec/daemon.md § 19.6](spec/daemon.md#196-目录预览)），隧道格式完全一样。格式的真源是 `anycon_protocol::preview::tunnel`（TS：`packages/protocol/src/preview.ts`，字节级一致由 `tests/vectors/preview.json` 保证）。

```
预览页 P（service worker）          hub                              daemon D
  │─ wss://<label>.<预览域名>/v1/ws ─►│                                  │
  │─ control.auth { preview_token } ─►│ 令牌 → (账号, 节点 D, label)       │
  │◄─ control.auth_ok { device_id: P, peers_online: [D] }               │
  │                                  │── control.preview_peer { P, label } ─►│
  │══ handshake: 01 ‖ ticket_id ‖ NKpsk0 第一条 ═══════════════════════════►│ 查票据、核对 label 和端口 / 目录
  │◄═ handshake: 00 ‖ NKpsk0 第二条（payload = PreviewHello）══════════════│
  │══ data: 隧道消息（ack ‖ 帧 …）══════════════════════════════════════►│ → 127.0.0.1:<端口> / 目录里的文件
  │◄═ data: 隧道消息 ══════════════════════════════════════════════════│
```

### 11.1 连接与身份

- 预览连接只在预览域名上接受：`wss://<label>.<预览域名>/v1/ws`，`Origin` 必须正好是这个预览 origin。第一帧 `auth { preview_token, protocol_version, client }`（不带 `device_token`，`client.kind = web`）。令牌不存在、过期、或绑定的不是这个主机名里的 label → `auth_fail { invalid }`；账号的预览连接数满 → `auth_fail { quota }`；账号被停用 → `auth_fail { suspended }`，关闭码 `4006`
- hub 给它一个临时 id P（和设备 id 同样格式），`auth_ok.peers_online` 里有 D（D 在线时）。之后它只能和 D 互发 `handshake` / `data`，别的一律不转发（控制消息忽略，发给别人的信封回 `dropped { not_paired }`）。D 上下线时它收到 `peer_online` / `peer_offline`
- hub 给 D 发 `preview_peer { peer: P, label }`；D 重连后，hub 对每条还在的预览连接再发一次。P 断开时 D 收到 `peer_offline { device: P }`
- 同一个预览 origin 的所有标签页共用一个 service worker，也就共用一条预览连接

### 11.2 握手

- 模式 `Noise_NKpsk0_25519_ChaChaPoly_BLAKE2s`。P 是 initiator：没有静态密钥，钉住 D 的静态公钥（`PreviewLaunch.node_public`）。D 是 responder。PSK = 票据密钥（32 字节），在第一条消息就混入。prologue = `"anycon-preview-v1"` ‖ `0x00` ‖ label ‖ `0x00` ‖ ticket_id（16 字节）：P 的 label 取自己的主机名，D 的取 `preview_peer.label`，hub 说谎只会让握手失败
- P → D 的 `handshake` 信封 body：`0x01`（版本）‖ ticket_id（16 字节）‖ Noise 第一条（payload 为空）
- D → P 的回复 body：`0x00` ‖ Noise 第二条，payload 是 JSON `PreviewHello { port?, dir?, expires_at_ms, session_id? }`（端口票据给 `port`，目录票据给 `dir`；P 核对它和 `PreviewLaunch` 里的目标一致）；或者 `0x01` ‖ 原因（UTF-8）：`unknown_ticket` `expired` `label_mismatch` `port_not_allowed` `disabled` `busy` `malformed`。拒绝回复不受 Noise 保护，只当提示用
- D 只处理已经收到 `preview_peer` 的 P 发来的握手；没收到就忽略（不回复）
- P 任何时候都可以重新发第一条消息。D 收到后丢掉 P 的旧传输和上面的全部 stream，重新开始
- 传输失步（解密失败、收到 `FRAGMENT` 帧体）：收方丢掉传输，发 `RESET` 帧体（`0x02`，§ 3）；P 收到或自己发现失步就重新握手

### 11.3 消息与帧

- `data` 信封 body = `0x00` ‖ 密文（§ 3 的 `WHOLE`）。一条隧道消息的明文上限 128 KiB，加密后仍小于一片，所以预览隧道**从不分片**
- 明文 = `ack`（u64 大端）‖ 帧\*。`ack` 是发送方此刻已经从对端收到并解密的传输消息条数（这条传输建立以来累计，不含握手）。只有 `ack`、没有帧的是**纯回执消息**
- 帧 = 类型（u8）‖ stream（u32 大端）‖ 载荷长度（u32 大端）‖ 载荷。一条消息里可以有多个帧，帧不跨消息。不认识的类型跳过

| 类型 | 名字 | 方向 | 载荷 |
|---|---|---|---|
| `0x01` | `REQUEST` | P→D | msgpack `PreviewRequestHead { method, path, headers: [[名, 值]…], websocket }`，打开一个 stream。`path` 以 `/` 开头、可带查询串；头名小写 |
| `0x02` | `RESPONSE` | D→P | msgpack `PreviewResponseHead { status, headers, encoding }`。`encoding = gzip` 时后面的 `DATA` 拼起来是 gzip 流，`headers` 里已经去掉 `content-encoding` / `content-length` |
| `0x03` | `DATA` | 双向 | 消息体的一段，≤ 64 KiB。占 stream 窗口 |
| `0x04` | `END` | 双向 | 空：这个方向的消息体结束 |
| `0x05` | `RESET` | 双向 | msgpack `PreviewReset { code, message? }`。`code`：`refused` `timeout` `too_large` `cancelled` `flow_control` `protocol` `limit` `internal`。立即终止 stream 的两个方向 |
| `0x06` | `WINDOW` | 双向 | u32 大端：给对端这个 stream 增加的窗口字节 |
| `0x07` | `WS_MESSAGE` | 双向 | 标志（u8：`0x01` 二进制、`0x02` 最后一段）‖ 数据。一条 WebSocket 消息可以拆成多段，最后一段带 `0x02`；拼起来 ≤ 16 MiB。数据字节占 stream 窗口 |
| `0x08` | `WS_CLOSE` | 双向 | 关闭码（u16 大端）‖ 原因（UTF-8，≤ 123 字节） |
| `0x09` | `GOAWAY` | D→P | stream 0，msgpack `PreviewGoaway { code, message? }`。`code`：`expired` `closed` `revoked` `disabled` `port_not_allowed` `shutdown`。D 随后丢掉这条传输 |

### 11.4 Stream

- stream id 由 P 分配：非零，严格递增。D 遇到不递增的 id → `RESET { protocol }`；同时打开的 stream 至多 256 个，超出 `RESET { limit }`
- **HTTP**：P 发 `REQUEST`、`DATA`\*（请求体）、`END`（没有请求体也要发，可以和 `REQUEST` 放同一条消息）。D 回 `RESPONSE`、`DATA`\*、`END`。两个方向都 `END` 了 stream 就结束
- **WebSocket**：P 发 `REQUEST { websocket: true }`（不发 `END`）。上游接受升级时 D 回 `RESPONSE { status: 101 }`，之后双方互发 `WS_MESSAGE`；一方发 `WS_CLOSE`，另一方回 `WS_CLOSE` 后结束。上游拒绝升级时 D 回普通的 `RESPONSE` + `DATA`\* + `END`
- `RESET` 之后到达的同一 stream 的帧一律忽略（包括 `WINDOW`）
- 头部 msgpack 编码后 ≤ 64 KiB，超了 `RESET { too_large }`

### 11.5 流控与回执

- **stream 窗口**：每个 stream 每个方向初始 256 KiB。`DATA` 和 `WS_MESSAGE` 的数据字节（不含标志字节）占窗口，收方消费后用 `WINDOW` 归还。超出窗口 → `RESET { flow_control }`
- **在途窗口（端到端回执）**：发送方给自己的每条传输消息从 0 编号，保留它的信封原文（含 `seq`），直到对端发来的 `ack` 大于这个编号才释放。未被回执的密文上限：D → P 8 MiB，P → D 2 MiB；满了就等回执，纯回执消息不受这个限制。这样在途窗口按往返时间周转，不受 § 3.1「保留 10 秒」的限制
- **何时回执**：每条发出去的消息都带当前的 `ack`。手里没有别的要发时：收到 ≥ 256 KiB 或 ≥ 32 条还没回执过的消息，立即发一条纯回执；否则最迟 50 ms 后发。收到纯回执本身不触发回执（避免来回）
- **和 hub 的背压**：照 § 3.1 的发送方规则——被退回的 `seq` 按升序原样重发，`rate_limited` 时暂停。`rate_limited.to` 有值（预览流量的账号预算）时只暂停发往这个对端的信封，别的对端照常。已经被回执的消息一定被 hub 转发过；被退回的 `seq` 原文已经不在了 → 重置传输（D 发 `RESET` 帧体，P 重新握手）
- `undeliverable { to: P }`：P 已经断开，D 丢掉它的传输

### 11.6 hub 看到什么

预览连接什么时候建立、断开，属于哪个账号、哪个节点、哪个 label，信封的大小和时间。看不到端口、目录、路径、请求和响应的任何内容；令牌只存哈希。

## 12. 本地直连

[ADR-80](decisions.md#adr-80-本地直连web-ui-经回环地址直接连本机的-daemon)。浏览器和 daemon 在同一台机器上时，Web 不经 hub、直接连 daemon 在回环上的 WebSocket 监听。daemon 侧的行为见 [spec/daemon.md § 28](spec/daemon.md#28-本地直连)，Web 侧见 [spec/web.md § 15](spec/web.md#15-本地直连)。

### 12.1 连接

- 地址：`ws://127.0.0.1:<port>/v1/direct`，`port` 在 18900–18909 之内（`anycon_protocol::DIRECT_PORTS`），由 `node.direct_open` 或 `node.info.direct.port` 告诉客户端
- daemon 在 WebSocket 升级之前检查：路径是 `/v1/direct`；`Host` 等于 `127.0.0.1:<监听端口>`；`Origin` 等于 daemon 配置的 `hub.url` 的 origin（scheme + host + 非缺省端口，小写比较）。任何一项不符回 `403`，不升级
- 没有认证帧，也没有 `control` 消息：连接打开后客户端发的第一封信封必须是 `handshake`

### 12.2 信封

每个 WebSocket 二进制帧是一封和经 hub 相同的外层信封（§ 3，MessagePack）。不同之处：

- 只有 `handshake`、`data`、`notify` 三种 `kind`；收到 `control` 或不认识的 `kind` 时 daemon 以 `1008` 关闭连接
- `from` 是客户端自称的设备 id，`to` 是节点的设备 id（`to` 不对以 `1008` 关闭）。`from` 不经 hub 认证：daemon 用登记在这个 id 名下的公钥做 IK responder，`from` 是冒充的，握手失败
- `seq` 照旧单调递增，用于和经 hub 时一样的重组和补事件；直连上没有 `backpressure` / `undeliverable` / `rate_limited`，流控靠 WebSocket 本身
- 单个帧的上限同 `ANYCON_MAX_ENVELOPE_BYTES` 的默认值；更大的消息照 § 3 分片

### 12.3 握手

- 客户端是 IK initiator（§ 4.2），用节点的静态公钥；daemon 用 `from` 对应的已配对公钥建 responder。`from` 不是已配对设备、公钥对不上、Twin 设备：daemon 以 `1008` 关闭，不回任何数据
- 握手完成之前 daemon 不发任何帧（不发错误说明）。从 TCP 连接被接受到 Noise 握手完成（包括 HTTP 升级）的连接同时最多 8 条，多出的连接直接关闭 TCP、不升级；从接受连接起 10 秒内没完成握手就关闭（已经升级的以 `1008` 关闭）
- 握手成功后这条直连就是这台设备在 daemon 上唯一的 Noise 会话：原来经 hub 或另一条直连的会话作废，事件、响应和 `notify` 都改发到直连。之后这台设备经 hub 或另一条直连再次握手成功，旧的直连以 `4001 superseded` 关闭

### 12.4 关闭码

| code | 含义 | 客户端怎么做 |
|---|---|---|
| `4001 superseded` | 同一设备有了更新的会话（另一个标签页、经 hub 重新握手） | 不立即抢回；按 web.md § 6.4 的标签页规则处理 |
| `4004 revoked` | 这台设备在这台节点上被吊销了（`node.revoke_device`；daemon 先发完这次 RPC 的响应再关） | 这台节点不再重连，和经 hub 时节点拒绝握手一样（提示重新配对这台节点）。只涉及这一台节点：和 hub 关闭码 `4004`（hub 吊销了整个设备）不同，不清 device token、不影响别的节点 |
| `4010 direct_disabled` | 节点关掉了直连（`node.direct_close`，或机器上把 `direct.enabled` 改成 `false`） | 清掉这台节点的直连标记，回退到 hub |
| 其他 / 连接意外断开 | daemon 重启、睡眠等 | 按 web.md § 15 的回退规则 |

daemon 每 30 秒发一次 WebSocket ping；75 秒收不到客户端的任何帧（含 pong）就关闭连接。

### 12.5 hub 看到什么

直连上的流量不经 hub：hub 看不到这台设备和这台节点之间消息的大小和时间。hub 仍然看得到页面加载、登录、设备列表等 HTTP 请求；浏览器到 hub 的 WebSocket 关着的时候，hub 看到这个浏览器离线。

## 13. 平台集成

[集成类型](../crates/protocol/src/integration.rs)和[公网入口类型](../crates/protocol/src/webhook.rs)由 Rust 定义。节点通过 `node.info.capabilities.integrations` 通告能力，旧节点没有该字段时按不支持处理。

- 授权客户端通过已有通道调用 `integration.status`、`integration.inbox`、`integration.accept`、`integration.ignore`、`integration.pause` 和 `integration.reply`。收下返回已有或新建的 `Todo`，回复返回投递任务，尚需查状态确认平台结果。
- `integration.inbox` 支持按条目 `id`、`todo_id` 查询，或用 `pending_only: true` 只查待处理。每页默认 40 条，最多 100 条。待处理排在已收下之前，组内按接收毫秒和条目 ID 倒序。收到 `next_cursor` 时用相同筛选条件把它作为下次的 `cursor`。游标只标记位置，条目被删后仍能翻页。分页读取的是当前状态，用户收下消息后它可能在另一组中出现。
- 以 `local.integration_` 为前缀的管理方法只向节点本机开放。插件进程使用[独立的标准输入输出协议](spec/integration-plugins.md#3-本机进程协议)，不签发设备身份。
- daemon 通过 [hub 的入口登记 API](spec/hub.md#14-webhook-入口登记) 取得入口授权，直接连接独立接收服务。透传使用独立 WebSocket 传送 TLS 字节。托管控制请求用 JSON，领取以 MessagePack 编码的 `ClaimedDelivery`，完成后逐条提交租约凭据。回调不经过设备信封、预览隧道或会话 Noise 通道。
- 托管登记和授权更新携带授权标记 `authorization` 及同一来源内递增的 `generation`。接收服务只接受更高版本或同版本同标记的重试。回调绑定接收时的标记，节点不把旧标记的事件按新规则执行。`integration.status` 的 `hosted_authorization_pending` 表示节点尚未确认该入口已同步当前授权，`stale_hosted_events` 记录因旧授权跳过的事件数。规则和转发目标只保存在节点。
