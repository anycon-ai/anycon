# @anycon/sdk

[简体中文](https://github.com/anycon-ai/anycon/blob/main/packages/sdk/README.zh-CN.md)

The TypeScript SDK for [Anycon](https://github.com/anycon-ai/anycon), **client side**: pair once, then connect to a node (daemon), manage projects and sessions, stream events, and handle permission requests.
The same code runs on Node ≥ 20 and in browsers (Node uses `ws`, browsers use the native WebSocket). ESM only. The full spec is [docs/spec/sdk.md](https://github.com/anycon-ai/anycon/blob/main/docs/spec/sdk.md) (the design docs are in Chinese for now).

```bash
npm install @anycon/sdk
```

```ts
import { pair, connect, policies } from '@anycon/sdk'

const hub = 'https://hub.anycon.ai'

// Once: run `anycon pair` on the node to get a pairing code (16 characters by default; `--short`
// gives 8, which is only suitable for a self-hosted hub). You can also pass the pairing link.
await pair(hub, { code: '7K3P-Q2MX-W4NH-8CRD', name: 'ci-runner' })
// await pair(hub, { code: 'https://hub.anycon.ai/pair#code=7K3P-Q2MX-W4NH-8CRD', name: 'ci-runner' })

const node = await connect(hub, { node: 'mac-mini' }) // `node` can be left out when only one node is paired
const agents = await node.agents.list() // the valid model / thinking / permission-mode values come from here
const session = await node.sessions.create({
  project: 'app',
  agent: 'claude-code',
  settings: { model: 'opus', thinking: 'high', mode: 'acceptEdits' },
})

for await (const ev of session.send('run the tests and fix whatever fails')) {
  if (ev.type === 'text_delta') process.stdout.write(ev.text)
  if (ev.type === 'permission') await ev.allow() // or ev.deny("don't delete files") / ev.allowSession()
  if (ev.type === 'turn_done') console.log(ev.usage)
}

// Rather not answer permission requests by hand? Pass a policy (it applies to sessions the SDK itself is using)
const node2 = await connect(hub, { onPermission: policies.allowReadsDenyRest })
const result = await session.run('translate the README into English') // { text, turnId, reason, usage, events }

await session.setSettings({ model: 'sonnet' }) // applies from the next turn; fields left out stay as they are
await session.setSettings({}, { clear: ['thinking', 'max_turns'] }) // resetting a field to unset needs clear
await session.cancel()
const { events } = await session.history({ afterSeq: 0 })
await node.close()
```

## Per-session worktrees and git (ADR-34)

Fork a conversation with `node.sessions.fork({ sessionId: session.id, prompt: 'Try another approach' })`. The prompt and attachments are optional. Pass `messageId` to retry the same first message, and pass `settings` or `workspace` to override inherited values. Pass `clear` to reset or remove inherited settings using the same rules as `session.setSettings()`. A worktree fork with a branch name and no explicit base still starts at the source commit and inherits the source worktree’s comparison base. Check `(await node.info()).capabilities.session_fork` and `AgentInfo.capabilities.fork` for the source agent. The child starts with its own history and usage. Read `child.summary.forked_from` to find the source session and inclusive history boundary. The SDK exports `ForkSessionParams`, `SessionForkParams`, and `SessionForkSource`.

Check a rewind target with `session.rewindCheck(messageId)`, then call `session.rewind(messageId, 'conversation' | 'files' | 'both')`. The scope defaults to `conversation`. The daemon retains the old events and returns a `SessionRewindResult` with the affected scopes. When file restore is incomplete, `data.partial` on the RPC error indicates the working directory may have changed. If files were fully restored before conversation rewind failed, `data.rewind_result` gives the completed file-only result.

Use `node.sessions.listNative({ project: 'app', agent: 'codex', limit: 30 })` to find terminal sessions in the project directory. Pass `next_cursor` back as `cursor` to fetch another page. Call `node.sessions.import({ project: 'app', agent: 'codex', agentSessionId, copy: true })` to get a `Session` with `summary.imported_from`. Takeover is the default and resumes the same native conversation. Both clients can write to it at once, so use a copy if the terminal session is still open. Copying requires `AgentInfo.capabilities.fork` and forks on the first send. Check the node's `session_import` and agent's `import` capabilities. Prior messages remain in the agent's native history. The SDK exports `ImportSessionParams`, `NativeSession`, `SessionImportListParams`, `SessionImportListResult`, `SessionImportParams`, and `SessionImportSource`.

A session can work in a git worktree (and branch) that the daemon creates for it, leaving the project's main directory alone. `sessions.create` without `workspace` works in the project directory itself. The SDK **does not read the node's `worktree.default` for you**. If you want a worktree, pass one explicitly:

```ts
const branches = await node.projects.branches('app') // { current, default_base, local, remote, truncated? }
const s = await node.sessions.create({
  project: 'app',
  agent: 'claude-code',
  // also accepts branch: 'feature/login'; if left out, the daemon picks a name
  workspace: { mode: 'worktree', base: branches.default_base },
  // optional: send the first message right after creating (the SDK generates a uuid v4 message_id)
  prompt: 'fix the login redirect',
})
// { id, branch, base, base_sha, path, state }: state starts as 'creating', becomes 'active'
// once the worktree is ready, and follows session.changed
s.worktree
// watch the first turn from the start (including the { type: 'git', action: 'worktree_created', … } event)
for await (const ev of s.events({ fromSeq: 0 })) {
  if (ev.type === 'git') console.log(ev.action, ev.branch)
  if (ev.type === 'turn_done') break
}

// branch / HEAD / ahead / behind / uncommitted / conflicts / merging / upstream; with includePr, also pr or pr_error
const st = await s.gitStatus({ includePr: true })
// { from_sha, files: [{ path, status, additions, deletions, untracked? }], truncated? }
const list = await s.diff()
// against: 'base' (the default, worktree sessions only) | 'uncommitted'; the patch is included only with path
const one = await s.diff({ against: 'uncommitted', path: 'src/a.ts' })
// { outcome: 'up_to_date' | 'merged' | 'conflicts' | 'aborted', commits, conflicts? }
const sync = await s.syncBase()
if (sync.outcome === 'conflicts') await s.syncBase({ abort: true })

// 'auto' (the default: remove if clean, keep if there are uncommitted changes) | 'keep' | 'remove' (discards uncommitted changes)
await s.archive({ worktree: 'auto' })
// deleteBranch: also runs git branch -D (unmerged commits are lost); only takes effect when the worktree is removed too
await s.delete({ worktree: 'remove', deleteBranch: true })

// WorktreeInfo[], including kept worktrees and those whose session was deleted
await node.worktrees.list({ project: 'app' })
// session not archived → busy; uncommitted changes without force → invalid (error.reason === 'uncommitted_changes')
await node.worktrees.remove(id, { force: true, deleteBranch: false })
```

- On an archived session, `send()` / `syncBase()` throw `RpcError` (`invalid`, `reason === 'archived'`). Call `unarchive()` first. While a session is running or waiting for approval, `archive()` throws `busy` (`cancel()` first, or answer the permission request).
- `archive()` / `delete()` without arguments send only `session_id`. Sessions without a worktree ignore these options.
- With `prompt`, `create()` doesn't collect the first turn's events for you. Call `s.events({ fromSeq: 0 })` right after creating the session (live events that arrive while history is being backfilled are held and appended afterwards, so seqs are strictly increasing with no duplicates). Permission policies also only answer once the session has an active `events()` / `send()`. You can pass your own idempotency key as `messageId`: if `create()` times out and you retry with the same key, the daemon returns the session it created the first time instead of opening a second one.
- When creation is refused, check `RpcError.code` / `.reason`: the project isn't `worktree_ready` → `invalid` / `not_worktree_ready`; the branch already exists → `exists`; `base` can't be resolved → `invalid` / `bad_base`. `syncBase` failures: a turn is running → `busy`; there are uncommitted changes → `invalid` / `uncommitted_changes`; the previous merge stopped in conflicts → `invalid` / `merge_in_progress`; fetch / merge failed → `internal` / `fetch_failed` / `git_failed`. `gitStatus` on a session that isn't in a git repository → `invalid` / `not_git`.

## Attachments (ADR-35, ADR-44)

Images and files are first sent to the node over the blob channel (`blob.put_begin` → `blob.put_chunk` in 512 KiB chunks with at most 2 in flight → `blob.put_end`). The message carries only the reference the daemon returns (`AttachmentRef`):

```ts
import { readFile } from 'node:fs/promises'
import { AttachmentError, acceptsAttachment } from '@anycon/sdk'

// any file: the daemon records the name and mime and doesn't look inside non-images
const doc = await node.uploadFile(await readFile('spec.pdf'), { name: 'spec.pdf' }) // mime defaults to the detected image type, else application/octet-stream

const ref = await node.uploadImage(await readFile('shot.png'), {
  name: 'shot.png', // without mime, the type is detected from the file header (png / jpeg / gif / webp)
  onProgress: (sent, total) => console.log(`${sent}/${total}`),
}) // → { blob_id, name, mime, bytes, width?, height? }
try {
  // the text can be an empty string
  for await (const ev of session.send("what's in this image?", { attachments: [ref] })) {
    if (ev.type === 'user_message' && ev.attachments) {
      // images from history (fetched page by page with blob.get)
      const { bytes } = await node.downloadAttachment(ev.attachments[0]!)
    }
  }
} catch (err) {
  if (err instanceof AttachmentError && err.reason === 'blob') {
    /* the image was reclaimed: uploadImage again, then resend */
  } else throw err
}
// a first message with only images works too
await node.sessions.create({ project: 'app', agent: 'claude-code', attachments: [ref2] })
// uploaded but not sent; if you don't discard it, the daemon reclaims it after 24 hours
await node.discardAttachment(ref3)

// any other file: same channel, same queue
const doc = await node.uploadFile(await readFile('spec.pdf'), {
  name: 'spec.pdf', // without mime: image header, else the extension, else application/octet-stream
}) // → { blob_id, name, mime: 'application/pdf', bytes }
if (acceptsAttachment(agent, doc.mime)) {
  // agent: an entry of node.agents.list()
  for await (const ev of session.send('summarize this', { attachments: [doc] })) { /* … */ }
}
```

- **Images vs. other files.** `image/png`, `image/jpeg`, `image/gif` and `image/webp` are images: the daemon checks the file header and reads the size, and an agent that takes images natively gets them as images. Any other file is not read by the daemon at all. What the agent takes natively (`capabilities.attachments`, usually just the four image types) goes to it directly; everything else is copied by the daemon into the session's working directory (`.anycon/attachments/<session_id>/`), and the paths are listed at the end of the text the agent receives. So every agent can use every file type, as long as the node reports `file_attachments`.
- **`uploadFile(bytes, { name, mime? })`.** Without `mime`, the SDK uses the file header for the four image types, then a small table of common extensions (`pdf`, `txt`, `md`, `csv`, `json`, `html`, `xml`, `yaml`, `zip`, `gz`, `tar`, `js`, `ts`, `py`, `rs`, `go`, …; see `guessMime`), and falls back to `application/octet-stream`. A file whose name ends in `.png` but whose content isn't a PNG is not guessed as an image. A `mime` you pass must be a well-formed `type/subtype` without parameters; it is lowercased before sending, and a malformed one throws `AnyconError('invalid_mime')` with nothing sent. The daemon is the real validation point. `uploadImage` stays image-only: any other `mime`, or no `mime` and an unrecognized header, throws `AnyconError('unsupported_image')`.
- **The SDK doesn't resize or re-encode images.** Keep each image to **≤ 2000 px on the long edge and about ≤ 1.5 MiB** yourself (for example, shrink it with `sharp` / ImageMagick first). The daemon's hard limits are 10 MiB per file (`sessions.max_attachment_bytes`) and at most 20 attachments per message, ≤ 20 MiB in total. Once an image is in a Claude Code session's history, it is resent with every later turn, so large images quickly push the session past Claude's request size limit. In the same way, `node.uploadImage()` uploads the bytes as they are: it **doesn't strip EXIF metadata (including GPS location) and doesn't apply the EXIF orientation**. Only the Web UI re-encodes images before upload. If privacy or orientation matters to you, handle it before `uploadImage` (for example, `sharp(bytes).rotate().toBuffer()` rotates according to EXIF, and its output has no metadata by default).
- Whether the node and agent take a file type: `acceptsAttachment(await node.info(), agent, ref.mime)` (true when the node reports `capabilities.file_attachments`, otherwise only for what the agent takes natively, `isNativeAttachment(agent, ref.mime)`; `agent` is an entry of `node.agents.list()`). Whether the node supports the blob channel: `(await node.info()).capabilities.blobs`; the limits are in `attachment_limits`.
- **Files and images the agent doesn't take natively are saved in the working directory.** Attachments in a mime type the agent accepts (`capabilities.attachments`) go to it directly. Everything else (every non-image file, and images in a format the agent doesn't take) the daemon copies to `.anycon/attachments/<session_id>/` in the session's working directory and lists, as relative paths, at the end of the text it hands to the agent. The `user_message` event keeps the original text and the attachment metadata. A single file is at most 10 MiB by default (`sessions.max_attachment_bytes`), a message carries at most 20 attachments, ≤ 20 MiB in total. If the copy fails (disk full, `.anycon/attachments` replaced by a symbolic link …), that turn ends with `error { code: 'attachment_failed' }`; fix the cause and resend. A daemon without `file_attachments` (older versions) takes images only, and answers other files with `unsupported`.
- Uploads on one `Node` (images and files alike) are **queued and go one at a time** (even a `Promise.all` batch has only one upload in progress, with 2 chunks in flight), so requests like "allow" or "stop" don't wait behind a multi-megabyte file. A chunk that times out (90 seconds per chunk by default, `requestTimeoutMs`) or is lost to a disconnect is retried up to 2 times. Explicit refusals from the daemon are not retried. On failure or `signal` abort, the SDK makes a best-effort `blob.discard`.
- Refusals throw `AttachmentError` (a subclass of `RpcError`; `.code` is unchanged and `.reason` is narrowed):

  | `reason` | `code` | When it happens / what to do |
  |---|---|---|
  | `too_large` | `invalid` | One file is over the node's limit, or one message totals more than 20 MiB: shrink it or split it across messages |
  | `quota` | `busy` | Unreferenced uploads on the node total more than 1 GiB: send them first, or `discardAttachment()` |
  | `disk_full` | `busy` | The node's data disk is nearly full |
  | `blob` | `not_found` | The referenced attachment was reclaimed (unused for 24 hours) or discarded: upload it again |
  | `blob_in_use` | `invalid` | The attachment is already used in another session (an attachment belongs to one session only): upload it again |
  | `in_use` | `invalid` | `discardAttachment` on an attachment that a message already references (it is deleted along with the session) |
  | `finalizing` / `incomplete` / `hash_mismatch` / `mime_mismatch` | `invalid` | The upload failed finalization or verification (the file header doesn't match an image `mime`, or the content was corrupted in transit) |

  A node without `file_attachments` (older daemons) turns away anything but what the agent takes natively with `RpcError` (`unsupported`). More than 8 concurrent uploads from this device → `RpcError` (`busy`, no `reason`). `uploadImage` with a non-image `mime`, or with no `mime` and an unrecognized file header → `AnyconError('unsupported_image')`; `uploadFile` with a malformed `mime` → `AnyconError('invalid_mime')`. In both cases nothing is sent.

## To-do list (ADR-54)

Each node keeps a personal to-do list (see [docs/spec/daemon.md § 21](../../docs/spec/daemon.md#21-清单)). `node.todos` is a thin wrapper over `todo.*`; a node reports support in `(await node.info()).capabilities.todo`, and an older node answers with `RpcError('unsupported')`. The SDK keeps no offline cache and replays nothing: when the node is offline these calls fail like any other request.

```ts
const todo = await node.todos.add({ title: 'Review the release notes', project: 'app' }) // an id (a lowercase hyphenated UUID) is generated for you; an id you pass yourself must have that form too
const { todos, has_more } = await node.todos.list() // open items, newest change first; { include_closed?, project?, limit?, before? }
await node.todos.update({ id: todo.id, state: 'done' }) // only the fields you pass change; `clear: ['project', 'due_ms', 'repeat']` empties optional fields
await node.todos.delete(todo.id)
node.on('todo_changed', (c) => console.log(c.id, c.deleted ? 'deleted' : c.todo)) // every client gets these, the caller too
```

- `add` is idempotent on `id`: after a timeout, retry with the same `id` and the node returns the existing item instead of creating a second one. The node fills in `source` and `unreviewed`; pass `agent: true` if the call is made on behalf of an agent (the item is then marked as added by an agent and unreviewed until a person reviews it, and the node keeps at most 100 such items).
- `repeat: { kind: 'daily' | 'weekdays' | 'weekly', at: 'HH:MM', weekday?: 1-7 }` (Monday = 1, node-local time) makes an item a repeating template that the node copies at each time (docs/spec/daemon.md § 26.9; check `capabilities.todo_repeat`). Only a person sets it: a connection that reports as `mcp`, or a write with `agent: true`, gets `forbidden`. The returned `repeat.next_ms` is computed by the node.
- `list` pages by `(updated_ms, id)`: while `has_more` is true, pass the last item's `{ updated_ms, id }` as `before`. A page can be shorter than `limit` (1 MiB budget per page). Items changed while you page can show up twice (de-duplicate by `id`) or be skipped (`todo_changed` tells you).
- Errors: `invalid` (`field`: the parameter; `reason` `too_many` / `too_many_unreviewed` when the list is full) and `not_found`, as `RpcError`.

## Platform inbox (ADR-92)

On an authorized, paired client, check the node's capabilities before opening the inbox. Fetch one page at a time. Keep the cursor and filters with the node that returned them.

```ts
if ((await node.info()).capabilities.integrations === true) {
  const filter = { pending_only: true, limit: 40 }
  const page = await node.integrations.inbox(filter)
  const cursor = page.next_cursor
  const loadOlder = cursor ? () => node.integrations.inbox({ ...filter, cursor }) : undefined
  // Render page.items as untrusted plain text. Offer loadOlder if present.
}
```

Show the source and sender before calling `accept({ id, title, description, project })` or `ignore(id)`. Accepting creates a to-do. If `description` is omitted, the incoming message text becomes its body; pass an empty string to leave the body empty. For an item with `can_reply`, confirm the original destination and full text before calling `reply({ id, text, request_id })`. Use a fresh request ID for each confirmed reply. If the RPC response is lost, repeat that request with the same ID. Check delivery progress with `status()`. If delivery is `uncertain`, check the original thread before sending again.

Use `pause(connectionId)` for a local connection. Public endpoints must be disabled on the node first. The [node CLI](../../docs/integrations.md) handles plugin installation, credentials, public reception, and sending to a chosen target.

## Twin (ADR-54)

`node.twin` is an online wrapper over `twin.*`, available when `(await node.info()).capabilities.twin === true`. It keeps no cache and replays nothing. Hide entry points on older nodes; direct calls receive `RpcError` (`unsupported`). Twin cannot approve permissions. Questions and reasons are model output: display them as untrusted plain text.

```ts
node.on('twin_changed', (change) => console.log(change.state, change.run))
node.on('twin_question', (notice) => console.log(notice.question))
const status = await node.twin.get()
await node.twin.set({ projects: ['app'], paused: true, max_sessions: 1, daily_dispatches: 5 })
const { run } = await node.twin.dryRun()
const { runs } = await node.twin.runs({ limit: 20 })
const { questions } = await node.twin.questions({ open_only: true })
if (questions[0]) await node.twin.answer({ id: questions[0].id, answer: 'app' })
await node.twin.set({ paused: false })
await node.twin.wake()
const todo = await node.todos.add({ title: 'Fix login', project: 'app', handler: 'twin' })
await node.todos.update({ id: todo.id, handler: 'me' })
```

`set` merges fields; `clear` resets agent / model / mode to node defaults. `dryRun()` waits up to 16 minutes by default, covering the maximum 15-minute judgment backend timeout; standard `RequestOptions` (`timeoutMs` / `signal`) can override it. A dry run consumes a judgment call and leaves a run record, executing no plan. Decisions preserve optional `note`, `question`, and `options`: supplementary agent instructions, questions, and answer choices. Render this model output as plain text. `wake()` returns `void`; execution still follows daemon coalescing, pause and budget limits. `runs` / `questions` preserve protocol result shapes and default to `{}`; paginate runs with `before_ms`. `twin_changed` delivers `{ state, run? }` and `twin_question` delivers `{ question }`, including answers and voided questions; subscribe before initiating operations. `todos.add` / `update` accept `handler: me | twin`. In a UI, let the person read and accept an agent item first with `update({ id, reviewed: true })`, then offer `update({ id, handler: 'twin' })`. The daemon also accepts explicitly requested atomic acceptance and handover; the SDK never accepts items automatically.

Twin runs can be triggered by `pr` (a pull request of a session the twin dispatched changed), and a to-do's history can contain `pr_event { session_id, event: checks_failed | merged | closed | reviewed, url? }` entries; the types follow the protocol, and clients must tolerate unknown values. `pr_event` carries no review text.

### Twin connections (ADR-56)

A node's twin can be paired with another node as a restricted `twin` device, so it can add to-dos there and have agents work on them inside the projects that node opens to the connection. A person sets this up from a client that is paired with both nodes: ask the node to use for a one-time code, then hand it to the node that will use it. The code is a secret: pass the result of `twinLinkCode()` straight to `twin.link`; the SDK does not cache or log it, and your code should not display or store it.

```ts
const { code } = await used.twinLinkCode() // on the node to be used (B): `node.twin_link_code`
const link = await using.twin.link({ code, node_id: (await used.info()).node_id }) // on the node that uses it (A)
const { links } = await using.twin.links() // name, group, online, last `peer_status`
await using.twin.unlink({ node_id: link.node_id }) // A forgets it; revoke the twin device on B to finish
// on B: what a connection may do (requester = the twin device's id), nothing is open by default
await used.twin.set({ requester: deviceId, projects: ['app'], max_sessions: 1, daily_dispatches: 5 })
const status = await used.twin.get({ requester: deviceId })
```

`twin.peerStatus()` is what a twin device itself calls on B (name, open projects, what is left); other callers get `forbidden`. A refused link carries `data.reason`: `accept_links_off`, `different_hub`, `code_expired` or `node_mismatch`. A node reports `node.info.twin_accept_links`; clients should only offer a node as a target when it has `capabilities.twin` and that is `true`. To-do history may contain `remote_dispatched` and `remote_result`, and decisions `node` and the skip reasons `remote_unavailable` / `remote_refused`; treat unknown values as unknown.

## Flows (ADR-82)

`node.flows` wraps the flow RPCs for saved definitions, runs, gates, and node settings. Show flow controls only when `(await node.info()).capabilities.flow === true`. An older node returns an `unsupported` RPC error. [Daemon flow RPCs](../../docs/spec/daemon.md#3012-rpc)

```ts
if ((await node.info()).capabilities.flow === true) {
  node.on('flow_changed', ({ id, deleted }) => console.log(id, deleted))
  node.on('flow_run_changed', ({ run }) => console.log(run.id, run.status))
  node.on('flow_run_exec', ({ run_id, exec }) => console.log(run_id, exec.seq))

  const { flows } = await node.flows.list()
  const template = flows[0]
  if (template) {
    const { run } = await node.flows.start({ flow_id: template.id, todo_id: todo.id })
    const { execs } = await node.flows.runGet({ id: run.id })
    console.log(execs.length)
  }
}
```

Use `get(id)`, `validate(params)`, `put(params)`, and `delete(id)` to manage definitions. Use `runs(params?)` to list runs, `runPause(id)`, `runResume(params)`, and `runCancel(id)` to control them, and `gateAnswer(params)` to answer a gate. `configGet()` and `configSet(params)` read and update the node's flow settings. Parameters and results keep their protocol shape. Page through runs with `before_ms` and execution records with `after_seq`. Each `flow_run_exec` event replaces the record at `(run_id, exec.seq)`.

## Rules (ADR-54)

Each node keeps a list of your rules, short instructions such as "write the failing test first". The active ones are written into the system prompt of the sessions a to-do is dispatched to (see [docs/spec/daemon.md § 23](../../docs/spec/daemon.md#23-决策档案)). Rules never change permissions. `node.rules` is a thin wrapper over `rule.*`; a node reports support in `(await node.info()).capabilities.rules`, and an older node answers with `RpcError('unsupported')`. The SDK does no offline caching or replay.

```ts
const rule = await node.rules.add({ text: 'Write the failing test first.', project: 'app' }) // active at once; `id` is generated for you; `status: 'pending'` waits for confirmation
const { rules, budget } = await node.rules.list() // oldest first; { status?, project? }; budget = { cap, node_bytes, projects }
await node.rules.update({ id: rule.id, status: 'disabled', if_updated_ms: rule.updated_ms }) // only the fields you pass change; `clear: ['project']`
const { text, rule_ids, bytes } = await node.rules.preview({ project: 'app' }) // what a new session of that project would get
await node.rules.delete(rule.id, { ifUpdatedMs: rule.updated_ms })
node.on('rule_changed', (c) => console.log(c.id, c.deleted ? 'deleted' : c.rule)) // every client gets these, the caller too
```

Extraction requires `capabilities.rule_extract` and a configured `node.info.judge.extract`. `node.rules.extract(sessionId)` returns `{ run?, points }`: zero points means no backend call or run. Otherwise match the `rule_extract_done` event's `run.id` to the returned run (subscribe before calling; a fast backend can finish before the response). The event carries `{ run }` and is broadcast to all online clients. Successful rules are pending review. `node.rules.extractRuns({ sessionId?, limit? })` returns `{ runs, usedToday, dailyCalls }`, newest first (default 20, maximum 100); fields within each run keep their protocol names. Rejections are `RpcError` with code `invalid` and reason `budget`, `busy`, or `not_configured`. A running extraction survives client disconnection; query the history after reconnecting.

- `add` is idempotent on `id`. `agent: true` says the call is made on behalf of an agent: the rule is stored as `pending` with source `agent` (pass `origin_session` to record the session it came from) and does nothing until a person confirms it with `update({ status: 'active' })`.
- A rule is at most 600 characters (line breaks allowed). The rules that are active for one session take at most 4096 bytes in all, template included; an `add` or `update` that would go over is refused with `RpcError` `invalid`, `reason` `over_budget` (`bytes` and `cap` say how far). At most 300 rules not counting rejected ones (`reason` `too_many`; rejected ones have a cap of their own and the oldest is deleted when it is full), and at most 50 agent-proposed rules waiting for review (`too_many_pending`). Bidirectional controls and zero-width characters are refused (`reason` `invisible`).
- A rule that is active but unused for 60 days is marked `stale: true` by the daemon. A stale rule is not injected and does not count toward the 4096 bytes; it stays `active`. Only a person restores it: `update({ id, stale: false })` (the same byte check as activating; `over_budget` if it does not fit). `stale: true` is refused (`invalid`, `field` `stale`).
- `if_updated_ms` (`ifUpdatedMs` for `delete`) refuses the change when the rule was changed since you read it: `invalid`, `reason` `changed`, `updatedMs` is the current value.
- `todos.dispatchPreview` also returns `rules_text`: the rules text the dispatch will put into the session's system prompt.

## API overview

- `pair(hubUrl, { code, name, storage?, profile?, headers?, ackTimeoutMs? })`: the joiner. `code` can be a 16-character (default) or 8-character (`anycon pair --short`) pairing code (case and hyphens don't matter), or a pairing link `https://hub/pair#code=…` / just `#code=…` (the code is in the URL fragment, which is not sent to the hub). The flow:
  1. Run `derivePairSecrets(code)` locally, **once** (Argon2id, 64 MiB × 3 passes; about 0.1–0.3 s in Node and 0.1–1 s with browser wasm, blocking the thread). `match_id` and the PSK come out of the same computation, and the PSK is zeroed after use. This adds that much time to every `pair()` in a pairing test, so don't set timeouts below 1 s.
  2. Connect to the hub → `PairJoin { match_id }` (**the pairing code is never sent to the hub**) → Noise XXpsk3 (as initiator, with the PSK from step 1) → `PairConfirm` → `PairDone`.
  3. **Wait for the daemon to send `pair.ack` over the newly established Noise transport** (up to `ackTimeoutMs`, 30 seconds by default). Check that `peer_id` is this device's permanent id, that `node_id == PairDone.peer`, and that `fingerprint` matches the fingerprint of the node public key from the handshake. **Only when every check passes is anything saved** (device identity + node public key). A timeout or mismatch → `PairingFailed`, and nothing is kept.

  The node name comes from `pair.ack` (authenticated, with control characters removed). The payload of the third handshake message carries this device's `{ name, kind, platform, version }`, which the daemon uses to display the device. Nodes are keyed by `PairDone.peer` (the permanent device id). If a node with the same id but a different public key is already stored → `NodeKeyChanged` is thrown and nothing is overwritten (see `forgetNode`). If the hub has invalidated the local identity (`auth_fail invalid | revoked` / close 4004), `pair()` clears it and retries with a fresh identity. For `headers`, see [Account ownership](#account-ownership-the-first-pairing-needs-a-cookie) below.
- `forgetNode(hubUrl, nodeNameOrIdPrefix, { storage?, profile? })`: forgets a locally stored node. Use it after `NodeKeyChanged`, once you've confirmed the new public key can be trusted, then `pair()` again.
- `connect(hubUrl, { node?, storage?, onPermission?, headers?, … })` → `Node`. Every time the WebSocket connects, or `peer_online` arrives (or `auth_ok.peers_online` includes the node), it does a new IK handshake. After a disconnect it reconnects with exponential backoff (1 s → 30 s; a hub restart, close code `4002`, uses 1–3 s with jitter).
- Several nodes at once: `const client = await Client.open(hubUrl)` plus `client.node('name')` for each node (the hub allows only one connection per device, so the nodes share one `Client`).
- `Node`: `info()`, `agents.list({ refresh? })` (cached by etag), `projects.list/create/clone/link/unlink/browse/branches/rename/trash/trashList/restore/purge` (`create` and `clone` take an optional `root`: one of the paths in `info().workspace_roots`, the primary root by default), `sessions.list/get/create/search` (`create` accepts `workspace`, `prompt`, `attachments`, `messageId`), `worktrees.list/remove`, `uploadImage(bytes, { name, mime?, signal?, onProgress?, requestTimeoutMs? })` / `uploadFile(bytes, { name, mime?, signal?, onProgress?, requestTimeoutMs? })` / `downloadAttachment(refOrBlobId)` / `discardAttachment(refOrBlobId)` (see [Attachments](#attachments-adr-35-adr-44) above), `todos.list/add/update/delete` (see [To-do list](#to-do-list-adr-54) below), `permissions.list`, `online` / `waitOnline()`, the events `online` / `offline` / `permission` / `permission_error` / `error` (non-fatal channel problems) / `session_changed` / `todo_changed` …, `call(method, params)` (typed), and `rpc(method, params)` (raw).
  - `projects.link(path, { name? })` registers an existing directory on the daemon's machine as a project, without moving or copying it. The path must be inside the daemon's `workspace.link_roots`. `unlink(name)` only removes the link and leaves the directory alone. `browse({ path?, showHidden? })` lists the subdirectories inside `link_roots` to choose from. Linked projects have `kind` `linked`, and `missing` is true when the directory is gone.
- `Session`: `send(text, { attachments?, messageId?, signal? })` → an iterable event stream (**sent immediately**; iteration runs until this turn's `turn_done` or an unrecoverable `error`; a `break` midway doesn't cancel the turn), `run(text)`, `respond(requestId, optionId | { answers }, message?)`, `setSettings(settings, { clear? })`, `cancel`, `stopTask(taskId)` / `taskOutput(taskId)` (one background task, by the `id` of its `task` event; only when the agent reports `capabilities.task_control`), `history`, `events()`, `rename/archive/unarchive/delete/restart` (`archive({ worktree? })`, `delete({ worktree?, deleteBranch? })`), `worktree` (getter), `gitStatus({ includePr? })`, `diff({ against?, path? })`, `syncBase({ abort? })`. `watch` / `unwatch` and catching up on events after a disconnect (`session.history`) are handled internally.
- Permissions: the `permission` event has `allow()` / `allowSession()` / `deny(message?)` / `respond(optionId)` / `answer(answers)`. An `onPermission` policy returns `'allow' | 'allow_session' | 'deny' | { option, message? } | { deny } | { answers } | undefined`. **Policies answer only for sessions the SDK itself is using (with an active `send()` / `events()`)**, and never decide for sessions the user opened in the Web UI. The SDK denies requests that nobody answers after `permissionTimeoutMs` (10 minutes by default).
  - **No silent escalation to `allow_always`.** `allow()` / `'allow'` only pick `allow_once`. If the request has no `allow_once` option, `allow()` fails with `no_matching_option`, and a policy's `'allow'` emits `node.on('permission_error', (error, request) => …)` and falls through to the timeout deny. To allow for the whole session, use `allowSession()` / `'allow_session'` explicitly (when there is no `allow_always` option it falls back to `allow_once`, which can only narrow the grant).
  - `policies.allowAll` **doesn't approve `mode_change` or `plan`** (switching the permission mode or approving a plan is an escalation), and doesn't handle `question`. Those are left to the caller or the timeout deny. To approve them as well, opt in explicitly: `policies.allowAllWith({ modeChange: true, plan: true })`. A policy callback that throws also emits `permission_error` instead of being swallowed.
- Errors: `PairingRequired`, `PairingFailed(reason)`, `NodeKeyChanged`, `NodeOffline`, `NodeRejected`, `AgentUnavailable(reason)`, `SettingsInvalid(field, reason)`, `NodeBusy`, `ProtocolMismatch(ours, theirs)`, `AttachmentError(code, reason)` (attachment refused; a subclass of `RpcError`), `RpcError(code)` (other protocol errors; `.code` is a stable snake_case string such as `already_resolved`), `ConnectionError`, `AnyconError` (the base class).

## Account ownership: the first pairing needs a cookie

Every device on the hub belongs to an account. Pairing decides the account like this (the rules are in [docs/spec/hub.md](https://github.com/anycon-ai/anycon/blob/main/docs/spec/hub.md) § 4, under "cross-account" and "daemon's first identity"):

- Whichever side already has an account, the host (daemon) or the joiner (SDK), decides. If the two sides have different accounts → `PairingFailed('forbidden')`.
- The SDK is the joiner and, like the CLI, has **no browser cookie**. So when the **daemon has paired before** (it is a registered device on the hub, with an account), `pair()` just works, and the new device is added to the daemon's account.
- A **brand-new daemon** (its first pairing after `anycon init`, with no account on the hub yet) plus an SDK without a cookie means neither side has an account → the hub replies `PairFailed { reason: 'forbidden' }` and stores nothing.

The most common approach is to do the first pairing in a browser (the Web UI's sign-in cookie puts the daemon into your account). For scripts or CI with no browser, use `headers` to send a sign-in cookie and pair the daemon into the account first. Get the cookie from `/auth/token`:

```bash
curl -si -X POST "$HUB/auth/token" -H 'X-Anycon: 1' -H 'Content-Type: application/json' \
  -d "{\"token\":\"$ANYCON_ADMIN_TOKEN\"}" | grep -iE '^set-cookie: (__Host-)?anycon_session='
```

The cookie's name depends on the hub's address: `__Host-anycon_session` on an https hub, `anycon_session` over plain http (localhost, LAN). Send back the `name=value` pair exactly as you received it.

```ts
// 1) The first time: with the cookie (run `anycon pair --json` on the node to get the code).
//    This SDK device also becomes the first paired device.
await pair(hub, { code, name: 'bootstrap', storage, headers: { Cookie: '__Host-anycon_session=…' } })
// 2) Any new device after that (run `anycon pair` on the node again): no cookie needed
await pair(hub, { code: code2, name: 'ci-runner' })
```

`headers` (accepted by `pair()`, `connect()` and `Client.open()`) are HTTP headers for the WebSocket upgrade request, and they **only take effect in Node / Bun**. The browser's native WebSocket can't set headers (the browser sends same-origin cookies itself), so they are ignored there. You can also use them for headers that a reverse proxy in front of the hub requires (such as Cloudflare Access's `CF-Access-Client-Id`). Paired devices authenticate with a device token, so `connect()` doesn't need a cookie.

## Storage

The device identity and paired nodes are stored locally, behind a minimal key-value interface, `SdkStorage { get, set, delete }`:

| Backend | Used for | Location |
|---|---|---|
| `FileStorage(dir)` | Default in Node / Bun | `$ANYCON_HOME/sdk/<hub-host>/<profile>/` (`ANYCON_HOME` defaults to `~/.anycon`); directory mode 0700, file mode 0600, atomic writes |
| `IndexedDBStorage(scope)` | Default in browsers | Database `anycon-sdk:<hub-host>/<profile>` |
| `MemoryStorage` | Tests / one-off scripts | In process |

`profile` defaults to `default`. Switch it with `ANYCON_PROFILE` or `{ profile }`. The profile becomes a directory name, so only letters, digits and `. _ -` are allowed (it must start with a letter or digit, be at most 64 characters, and not contain `..`). Path separators, `..` or an empty string throw `invalid_profile`. An empty `ANYCON_HOME` is treated as unset. In CI you can inject credentials without writing to disk: `ANYCON_DEVICE_KEY` (the 32-byte private key, hex) + `ANYCON_DEVICE_TOKEN`, plus the node to connect to, `ANYCON_NODE_ID` + `ANYCON_NODE_KEY` (the daemon's public key, hex).

## Device token rotation

The hub signs a device token when you pair. To shorten how long a leaked token stays useful, the SDK rotates it (`rotate_token` → `token_rotated`; the hub keeps the previous token valid for another 60 s and accepts at most one rotation per device per minute).

- **Identity kept by the SDK** (written by `pair()`, or in the `storage` you pass): after authenticating, `connect()` / `Client.open()` rotates a token that is 30 days old or older. The new token and its issue time (`tokenIssuedAtMs`) are written back in **one** `storage.set` (`FileStorage`: temporary file + rename, mode 0600), and only then used for reconnects. Records without an issue time (and issue times in the future, after a clock change) count as old and are rotated once on the next connect. If the reply doesn't arrive, the request is sent again after 75 s (the first 3 sends of a connection are 75 s apart), then re-checked hourly, so a connection that stays up for weeks still rotates. Resending helps when the request was ignored as too soon, or when the reply was lost on a connection that stayed up. It does not help after a reconnect: the hub only lets a connection that authenticated with the current token rotate, so if a reply is lost and the client reconnects with the old token inside the 60 s grace, it cannot rotate again and has to pair again once the grace is over. `close()` waits up to 2 s for a reply that is still on its way so a script that exits right after connecting doesn't lose the new token. A failed storage write isn't fatal: the new token stays in memory for this process's reconnects, and the event says `persisted: false`.
- **Credentials from environment variables** (`ANYCON_DEVICE_KEY` / `ANYCON_DEVICE_TOKEN`) are **not rotated automatically**: the SDK has nowhere to save a new token, and rotating without saving locks the device out (the old token stops working after 60 s; you would have to pair again and revoke the old device). Call `client.rotateToken()` yourself and save the returned `deviceToken`.

```ts
import { Client } from '@anycon/sdk'

const client = await Client.open(hubUrl, {
  // Called on every successful rotation. With env credentials the SDK doesn't write
  // anything, so this is where you store the new token.
  onTokenRotated: ({ deviceToken, persisted }) => {
    if (!persisted) secrets.put('ANYCON_DEVICE_TOKEN', deviceToken)
  },
})
client.on('tokenRotated', (rotation) => {}) // same payload: { deviceToken, issuedAtMs, persisted, persistError? }
const rotation = await client.rotateToken() // rotate now; resolves with the same object
```

`rotateToken({ timeoutMs })` waits up to 10 s by default. It rejects with `not_connected` before the hub connection is up, `rotate_timeout` if the hub doesn't answer (a second request within a minute of the previous rotation is ignored, so is a request on a connection that authenticated with an old token, and hubs without rotation never answer), and fails if the connection drops or the client closes while waiting. A reply that arrives after the timeout is still applied. `connect()` doesn't expose the `Client`; use `Client.open()` to rotate on demand. `ClientOptions.tokenRotation` has `auto: false` to turn off automatic rotation, and `maxAgeMs` / `retryAfterMs` / `recheckMs` / `closeWaitMs` to change the timings (mainly for tests).

## Large messages and transport desync

The hub limits the size of a single envelope (256 KiB by default), and a page of `session.history` or a single `tool_result` can be larger. So the SDK encrypts each JSON-RPC message and then uses `frame` (`@anycon/protocol`, ADR-30) to split it into `data` envelopes of ≤ 200 KiB, which the peer reassembles and then decrypts. This works the same in both directions. Noise nonces are sequential, so **losing any fragment desynchronizes the transport**. Therefore:

- For a paired `(from, to)`, the hub only forwards an envelope or bounces it back with `backpressure { to, seq }`. It **never drops one silently**, and bounces are "sticky": once a seq is bounced, the hub lets through only the smallest bounced seq (moving on only after it is resent successfully) and bounces everything else ([docs/protocol.md](https://github.com/anycon-ai/anycon/blob/main/docs/protocol.md) § 3.1). So the SDK keeps the **raw bytes** of recently sent envelopes (capped by size: 16 MiB by default, with a protocol minimum of 8 MiB; adjust it with `connect({ resendBufferBytes })`).
  - Envelopes sent less than 10 s ago, and bounced envelopes waiting to be resent, are **never evicted**. When the retained bytes go over the cap, the SDK **pauses sending new envelopes** instead of evicting (it treats the cap as an in-flight window and continues once the oldest batch is older than 10 s).
  - On `backpressure`, the SDK **pauses** sending anything new to that node, collects the bounced seqs, and waits `retry_after_ms` (from the latest `rate_limited`, capped at 30 s; otherwise 100–300 ms plus jitter, doubling on consecutive bounces up to about 2.4 s). It then resends every bounced seq **in ascending order, byte for byte** (without re-encrypting), and then sends the queued new requests. If envelopes are bounced again during the resend, it runs another round.
  - If the hub reports a seq the SDK didn't keep (never sent, or not from the current transport), the order can't be guaranteed: the SDK drops the Transport and does a new IK handshake (in-flight requests fail with `NodeOffline`).
  - When a `handshake` envelope is bounced, the SDK waits `retry_after_ms` (otherwise 300–1000 ms plus jitter, doubling on consecutive bounces, capped at 30 s) and then handshakes again, without resending right away or resetting.

  This is how 5 MiB and 9 MiB `fs.read` replies, and sustained traffic of tens of MiB, still arrive in order.
- On a decryption failure, an out-of-order / oversized / malformed fragment, or a `RESET` frame from the daemon, the SDK drops the Transport (in-flight requests fail with `NodeOffline`) and does a new IK handshake right away. Later requests work as usual.
- The hub's `dropped { seq, reason }` arrives at most once per connection per second. It signals that something wrong was sent and is not a per-envelope receipt, so the SDK **doesn't resend on it**: `node.on('error', …)` receives an `AnyconError` (`envelope_too_large` means still over the limit after fragmenting, i.e. the hub's `ANYCON_MAX_ENVELOPE_BYTES` is smaller than one fragment; `not_paired` becomes `NodeRejected`), in-flight requests fail, and the channel handshakes again.
- The hub's `rate_limited { retry_after_ms }` is a "how long to pause" hint for the **whole hub connection** (all nodes, resends included). It comes with `backpressure`, is capped at 30 s, resets on reconnect, and **doesn't mean an envelope was dropped**. Until it expires, new envelopes for every node are queued, and bounced seqs also wait until then to be resent. It doesn't fail requests, start a new handshake, or emit an `error` event, and the SDK doesn't treat the transport as desynchronized just because data was sent within the last second.

## Rule sync scope

`node.rules.add({ text, sync: 'group' })` and `node.rules.update({ id, sync: 'group' })` write only to that node. New rules default to `node`; project rules and pending rules cannot use `group`. The SDK does not synchronize across nodes or keep a group outbox. Web copies confirmed group rules to paired nodes in the same nonempty group, retries offline targets, and offers group alignment for differences and refusals. Switching a rule back to `node` leaves other nodes’ copies unchanged.

## Development

```bash
bun run --cwd packages/sdk test         # bun test
bun run --cwd packages/sdk test:node    # the same tests on Node: node --import tsx --conditions source --test
bun run --cwd packages/sdk typecheck
bun run --cwd packages/sdk build        # builds @anycon/protocol first, then tsc → dist/
```

`just test-sdk-real` runs end-to-end tests against a **real** `anycon-hub` + `anycon daemon` (mock agent). It builds them with `cargo build -p anycon-hub -p anycon-cli` and then runs `ANYCON_SDK_REAL=1 bun test tests/real.e2e.test.ts`; run `just gen-wasm` first. The tests use a temporary directory, random ports, and a fixed `ANYCON_ADMIN_TOKEN`:

- First, a `pair()` with the admin cookie pairs the daemon into the account. Then a regular `pair()` → `connect()` → `info` / `agents.list` / `projects.create` / `sessions.create` → `send('run permission')` (permissions, `tool_call`, usage) → `history()` cross-check → `setSettings` → `cancel()`.
- The last three cases cover large messages and heavy traffic: a 5 MiB `fs.read` reply arrives byte for byte; after 10 × 3 MiB in a row (30 MiB in total), the node is still online with no 30-second timeout; and the SDK, as the sender, sends 13 × 900 KiB `session.send` calls back to back, goes over the client budget of 10 MiB per minute, then pauses, waits, and resends until all of them complete without disconnecting. These rely on the hub's sticky rule and per-connection-kind rate budgets, and on the daemon resending in ascending order. On failure, the error includes the tail of the hub / daemon logs.

The real-stack tests are skipped by default. They run on Node too: `ANYCON_SDK_REAL=1 node --import tsx --conditions source --test tests/real.e2e.test.ts`. Override the binary directory with `ANYCON_BIN_DIR` (default `target/debug`).

The other, fast tests use two fakes:

- `tests/fake-hub.ts`: a real WebSocket server that only forwards. It implements Auth / `PairBegin { match_id }` / `PairJoin { match_id }` / forwarding / undeliverable / sticky backpressure per `(from, to)` (an `interceptor` returning `'backpressure'` / `'rate_limited'` bounces an envelope, and every later envelope is bounced until the bounced seq is resent successfully; `arrivals` / `bounced` record the order of arrivals and bounces) / `dropped`, following the real hub's wire conventions: permanent ids are assigned only at `PairDone`, temporary connections can only send `PairJoin` / `PairConfirm`, and envelopes over `maxEnvelopeBytes` get `dropped { too_large }`. It can also misbehave (`forgePairDoneOnConfirm`, `tamperPairDonePeer`) to test that pairing can't be fooled by a man in the middle.
- `tests/fake-daemon.ts`: a Noise responder written in TS. It generates the pairing code locally and handles `pair.ack`, `frame` fragmentation / reassembly / RESET, scripted `node.info` / `agent.list` / `workspace.*` / `session.*` / `permission.*` / `test.echo`, and `blob.*` following the real daemon's rules, with `blobChunkSize`, `maxAttachmentBytes`, `blobRefusal` (`quota` / `disk_full`), `chunkHook` (delays a chunk or makes it fail), and `chunksPeak` (the number of chunks being processed at once) for the attachment tests.

Every scenario runs once against each of two Noise implementations: `tests/mock-crypto.ts` (a toy implementation shaped like real Noise, always available) and the real wasm (present in `packages/protocol/wasm/` after `just gen-wasm`; if it's missing, a notice is printed and only the mock runs).

## License

[Apache-2.0](https://github.com/anycon-ai/anycon/blob/main/LICENSE)
