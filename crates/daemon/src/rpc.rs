//! RPC 调度器：本机 socket 以及经 hub 或回环直连的 Noise 对端共用（docs/spec/daemon.md § 12、§ 28）。
//!
//! 每个调用带 [`Caller`](crate::clients::Caller)（device_id / 名称 / 类型 / 是否本机），用于审计。方法名见 `anycon_protocol::methods`；
//! 另有仅本机可用的 `local.*` 方法（CLI 管理用），不属于客户端协议。

use std::sync::Arc;

use anycon_protocol::{
    methods, AgentDiagnoseParams, AgentListParams, AgentStatus, AgentUsageParams, BlobGetParams, BlobIdParams,
    BlobPurpose, BlobPutBeginParams, BlobPutChunkParams, Empty, ErrorCode, FsListParams, FsReadParams, JobCancelParams,
    JobStarted, NodeAttachmentLimits, NodeAuditParams, NodeAuditResult, NodeCapabilities, NodeDeleteJudgeBackendParams,
    NodeDevicesResult, NodeDirectCloseParams, NodeEnrollApproveParams, NodeEnrollIdParams, NodeGetConfigParams,
    NodeInfo, NodeLogsParams, NodePairBeginParams, NodeRevokeDeviceParams, NodeSetAgentDefaultsParams,
    NodeSetConfigParams, NodeSetEnrollEnabledParams, NodeSetEnrollPasswordParams, NodeSetJudgeBackendParams, NodeStats,
    NodeWorktreeSettings, PermissionListParams, PermissionRespondParams, PreviewCloseParams, PreviewOpenParams,
    PreviewPortsParams, PreviewSetPortAllowedParams, RenamedProject, RpcError, RpcId, RpcMessage, RpcRequest,
    RuleAddParams, RuleDeleteParams, RuleListParams, RulePreviewParams, RuleUpdateParams, SessionArchiveParams,
    SessionCreateParams, SessionDeleteParams, SessionDiffParams, SessionForkParams, SessionGitStatusParams,
    SessionHistoryParams, SessionIdParams, SessionImportListParams, SessionImportParams, SessionListParams,
    SessionMarkReadParams, SessionPromoteParams, SessionRenameParams, SessionSearchParams, SessionSearchResult,
    SessionSendParams, SessionSetMarksParams, SessionSetSettingsParams, SessionSyncBaseParams, SessionWorkspaceMode,
    TodoAddParams, TodoDeleteParams, TodoDispatchParams, TodoDispatchPreviewParams, TodoHistoryParams, TodoIdParams,
    TodoListParams, TodoUpdateParams, TrashEntry, WorkspaceBranchesParams, WorkspaceBrowseParams, WorkspaceCloneParams,
    WorkspaceCreateParams, WorkspaceLinkParams, WorkspaceNameParams, WorkspaceRemoveWorktreeParams,
    WorkspaceRenameParams, WorkspaceTrashIdParams, WorkspaceTrashListResult, WorkspaceWorktreesParams,
    PROTOCOL_VERSION,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::clients::ClientHandle;
use crate::daemon::Ctx;
use crate::mirror::serve as mirror;

type RpcResult<T> = Result<T, RpcError>;

/// 仅本机 socket 可用的管理方法（不属于客户端协议）。
pub mod local_methods {
    pub const FLOW_CHECK_SET: &str = "local.flow_check_set";
    pub const FLOW_CHECK_DELETE: &str = "local.flow_check_delete";
    pub const STATUS: &str = "local.status";
    pub const RENAME_DEVICE: &str = "local.rename_device";
    pub const CONFIG_RELOAD: &str = "local.config_reload";
    /// `anycon pair` 等新设备时问「这次配对被 hub 拒绝了吗」。参数 `{ "expires_at_ms": <node.pair_begin 返回的值> }`，
    /// 结果 `{ "failed": null }` 或 `{ "failed": { "reason": "quota", "at_ms": <失败时间> } }`（`reason` 是
    /// `pair_failed.reason` 的 snake_case 名字，或 `replaced`：同一个 daemon 上又开始了新的 `pair_begin`，这次的短码作废了）。
    /// 只有这次配对自己的失败才会出现，别的配对的不算。
    pub const PAIR_OUTCOME: &str = "local.pair_outcome";
    /// `anycon export`：把会话历史（含附件）写成一个 zip。参数 [`crate::transfer::ExportParams`]，结果
    /// [`crate::transfer::ExportResult`]；进度以 `local.progress` 通知只发给发起的连接。路径是 daemon 所在机器上的绝对路径，
    /// 所以只能走本机 socket（经 hub 调用一律 `forbidden`）。
    pub const EXPORT: &str = "local.export";
    /// `anycon import`：导入一个 `local.export` 产生的 zip。参数 [`crate::transfer::ImportParams`]，结果
    /// [`crate::transfer::ImportResult`]。同上，只能走本机 socket。
    pub const IMPORT: &str = "local.import";
    /// 本机连接声明自己是什么客户端：参数 `{ "client": "cli" | "mcp" }`（[`crate::clients::LocalClientKind`]，固定枚举，别的值 `invalid`），
    /// 结果 `{ "client": "<种类>" }`。daemon 据此把这条连接之后的审计设备名记成 `local-cli` / `local-mcp`；不声明就是 `local-cli`。
    /// 只在本机 socket 上有（经 hub 调用一律 `forbidden`，经 hub 的连接身份由配对的设备决定）。声明只影响这一条连接，
    /// 只是标注，不改变权限。
    pub const SET_CLIENT: &str = "local.set_client";
    /// 本机用户显式检查或安装更新。
    pub const UPDATE_CHECK: &str = "local.update_check";
    pub const UPDATE: &str = "local.update";
    pub const INTEGRATION_UNINSTALL: &str = "local.integration_uninstall";
    pub const INTEGRATION_INSTALL: &str = "local.integration_install";
    pub const INTEGRATION_CONNECTION_PUT: &str = "local.integration_connection_put";
    pub const INTEGRATION_CONNECTION_SET_ENABLED: &str = "local.integration_connection_set_enabled";
    pub const INTEGRATION_CONNECTION_REVOKE: &str = "local.integration_connection_revoke";
    pub const INTEGRATION_RULE_PUT: &str = "local.integration_rule_put";
    pub const INTEGRATION_RULE_DELETE: &str = "local.integration_rule_delete";
    pub const INTEGRATION_SEND: &str = "local.integration_send";
    pub const INTEGRATION_HOSTED_PREVIEW: &str = "local.integration_hosted_preview";
    pub const INTEGRATION_HOSTED_ENABLE: &str = "local.integration_hosted_enable";
    pub const INTEGRATION_HOSTED_DISABLE: &str = "local.integration_hosted_disable";
    pub const INTEGRATION_FORGET_ENDPOINT: &str = "local.integration_forget_endpoint";
    pub const INTEGRATION_PASSTHROUGH_PREVIEW: &str = "local.integration_passthrough_preview";
    pub const INTEGRATION_PASSTHROUGH_ENABLE: &str = "local.integration_passthrough_enable";
    pub const INTEGRATION_PASSTHROUGH_DISABLE: &str = "local.integration_passthrough_disable";
}

fn err(code: ErrorCode, msg: impl Into<String>) -> RpcError {
    RpcError::new(code, msg)
}

fn params<T: DeserializeOwned>(v: Value) -> RpcResult<T> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|e| err(ErrorCode::Invalid, format!("invalid params: {e}")))
}

/// 流程方法的参数：解析失败只给固定的消息，不回显任何值（流程里有用户内容）。
fn flow_params<T: DeserializeOwned>(v: Value) -> RpcResult<T> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|_| err(ErrorCode::Invalid, "invalid params"))
}

fn mirror_params<T: DeserializeOwned>(v: Value) -> RpcResult<T> {
    // serde 的错误可以带入请求里的原文，镜像内容不能进日志或错误应答。
    serde_json::from_value(v).map_err(|_| err(ErrorCode::Invalid, "invalid mirror parameters"))
}

fn trim_device_node_info(info: &mut NodeInfo) {
    info.workspace_root = None;
    info.workspace_roots.clear();
    info.judge = None;
    info.update_available = None;
    info.update = None;
    info.capabilities.update = false;
    info.capabilities.update_check = false;
}

fn ok<T: Serialize>(v: T) -> RpcResult<Value> {
    serde_json::to_value(v).map_err(|e| err(ErrorCode::Internal, e.to_string()))
}

fn update_error(error: crate::update::InstallError) -> RpcError {
    use anycon_protocol::UpdateReason;
    let code = match error.reason {
        UpdateReason::Busy => ErrorCode::Busy,
        UpdateReason::NoUpdate => ErrorCode::NotFound,
        UpdateReason::UnsupportedInstallation => ErrorCode::Unsupported,
        UpdateReason::RemoteDisabled | UpdateReason::CheckDisabled | UpdateReason::AlreadyRolledBack => {
            ErrorCode::Forbidden
        }
        _ => ErrorCode::Internal,
    };
    let mut result = err(code, error.to_string());
    if let Some(data) = &mut result.data {
        data.reason = serde_json::to_value(error.reason).ok().and_then(|v| v.as_str().map(str::to_owned));
    }
    result
}

pub struct Rpc {
    ctx: Arc<Ctx>,
}

impl Rpc {
    pub fn new(ctx: Arc<Ctx>) -> Arc<Rpc> {
        Arc::new(Rpc { ctx })
    }

    pub fn ctx(&self) -> &Arc<Ctx> {
        &self.ctx
    }

    /// 处理一个请求，产出对应的响应消息。
    /// 每个请求的处理耗时记一条 debug 日志（只有方法名和毫秒数，分析连接慢时用 `ANYCON_LOG=anycon_daemon=debug` 打开）。
    pub async fn handle_request(&self, client: &Arc<ClientHandle>, req: RpcRequest) -> RpcMessage {
        self.prepare_response(client, req).await.0
    }

    async fn prepare_response(
        &self,
        client: &Arc<ClientHandle>,
        req: RpcRequest,
    ) -> (RpcMessage, Option<tokio::sync::oneshot::Sender<()>>) {
        let mut spawn_ready = None;
        let id: RpcId = req.id.clone();
        let started = std::time::Instant::now();
        // 分发的 future 很大（每个方法的处理都在里面），放在堆上：调用方（连接任务、测试）的栈不随方法数增长
        let res = Box::pin(self.dispatch(client, &id, &req.method, req.params, &mut spawn_ready)).await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        tracing::debug!(method = %req.method, elapsed_ms, ok = res.is_ok(), "rpc handled");
        let response = match res {
            Ok(v) => RpcMessage::result(id, v),
            Err(e) => {
                if e.stable_code() == Some(ErrorCode::Internal) {
                    tracing::warn!(method = %req.method, error = %e.message, "rpc internal error");
                }
                RpcMessage::error(id, e)
            }
        };
        (response, spawn_ready)
    }

    async fn dispatch(
        &self,
        client: &Arc<ClientHandle>,
        id: &RpcId,
        method: &str,
        p: Value,
        spawn_ready: &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> RpcResult<Value> {
        let c = &self.ctx;
        let caller_owned = client.caller();
        let caller = &caller_owned;
        mirror::authorize(c, caller, method, &p)?;
        // Twin 设备（另一个节点的 Twin）只能调白名单里的方法、只碰它自己的项和会话：在进入任何处理之前集中检查一次，
        // 名单之外和别人的项 / 会话一律 `forbidden`（先于 `not_found`，docs/spec/daemon.md § 27.3）
        if caller.is_twin_device() {
            crate::twin_device::authorize(c, caller, method, &p).await?;
        }
        if matches!(
            method,
            methods::TWIN_SET
                | methods::TWIN_WAKE
                | methods::TWIN_DRY_RUN
                | methods::TWIN_ANSWER
                | methods::TWIN_DELETE_RUNS
        ) {
            crate::twin::human(caller)?;
        }
        let native_query = match method {
            methods::SESSION_IMPORT_LIST => Some(c.sessions.admit_native_query(false).await?),
            methods::SESSION_IMPORT => Some(c.sessions.admit_native_query(true).await?),
            _ => None,
        };
        let _activity = if matches!(method, methods::NODE_INFO | local_methods::STATUS) {
            None
        } else {
            Some(c.installer.activity.try_read().map_err(|_| err(ErrorCode::Busy, "daemon is installing an update"))?)
        };
        match method {
            methods::MIRROR_STATUS => ok(mirror::scope::status(c, caller).await?),
            methods::MIRROR_CHECK_START => ok(mirror::checks::start(&self.ctx, caller, mirror_params(p)?).await?),
            methods::MIRROR_CHECK_GET => ok(mirror::checks::get(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_CHECK_CANCEL => {
                mirror::checks::cancel(c, caller, mirror_params(p)?).await?;
                ok(Empty {})
            }
            methods::MIRROR_SCOPE_GET => ok(mirror::scope::get(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_SCOPE_SET => {
                mirror::scope::check_field_types(&p)?;
                ok(Box::pin(mirror::scope::set(c, caller, mirror_params(p)?)).await?)
            }
            methods::MIRROR_SPAWN => {
                let (result, ready) = Box::pin(mirror::runs::spawn(c, caller, client, mirror_params(p)?)).await?;
                *spawn_ready = Some(ready);
                ok(result)
            }
            methods::MIRROR_SEND => ok(mirror::runs::send(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_RESPOND => ok(mirror::runs::respond(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_CANCEL => ok(mirror::runs::cancel(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_SET_SETTINGS => ok(mirror::runs::settings(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_SHUTDOWN => ok(mirror::runs::shutdown(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_FORGET => ok(mirror::runs::forget(c, caller, mirror_params(p)?).await?),
            methods::MIRROR_TOOL_LIST => {
                let p: anycon_protocol::MirrorToolListParams = mirror_params(p)?;
                let workspace = c.mirror_runs.workspace(&p.token)?;
                ok(anycon_protocol::MirrorToolListResult { tools: workspace.tools.clone() })
            }
            methods::MIRROR_TOOL_CALL => {
                let p: anycon_protocol::MirrorToolCallParams = mirror_params(p)?;
                let workspace = c.mirror_runs.workspace(&p.token)?;
                ok(workspace.call(p).await?)
            }
            methods::MIRROR_TOOL_CANCEL => {
                let p: anycon_protocol::MirrorToolCancelParams = mirror_params(p)?;
                let workspace = c.mirror_runs.workspace(&p.token)?;
                ok(workspace.cancel(&p.id))
            }
            methods::MIRROR_RESULT => ok(mirror::runs::result(c, caller, mirror_params(p)?)?),
            methods::MIRROR_ATTACH => ok(mirror::runs::attach(c, caller, client, mirror_params(p)?)?),
            methods::MIRROR_ACK => ok(mirror::runs::ack(c, caller, mirror_params(p)?)?),
            methods::NODE_MIRROR_LINK_CODE => ok(c.peers.mirror_link_code(caller).await?),
            methods::MIRROR_LINK => {
                crate::mirror::link::human(caller)?;
                ok(Box::pin(c.mirror_links.link(c, caller, mirror_params(p)?)).await?)
            }
            methods::MIRROR_LINK_SET => {
                crate::mirror::link::human(caller)?;
                ok(Box::pin(c.mirror_links.link_set(c, caller, mirror_params(p)?)).await?)
            }
            methods::MIRROR_LINKS => {
                crate::mirror::link::human(caller)?;
                ok(c.mirror_links.links(c).await?)
            }
            methods::MIRROR_UNLINK => {
                crate::mirror::link::human(caller)?;
                ok(Box::pin(c.mirror_links.unlink(c, caller, mirror_params(p)?)).await?)
            }
            methods::TWIN_GET => {
                let p: anycon_protocol::TwinGetParams = params(p)?;
                ok(Box::pin(crate::twin::get_for(c, p.requester.as_deref())).await?)
            }
            methods::TWIN_PEER_STATUS => ok(crate::twin_device::peer_status(c, caller).await?),
            // Twin 连接的 A 侧（docs/spec/daemon.md § 27.2、§ 27.4）：只由人调用；没有任何方法能经 A 调 B
            methods::TWIN_LINK => ok(Box::pin(c.twin_links.link(c, caller, params(p)?)).await?),
            methods::TWIN_LINKS => {
                crate::twin::human(caller)?;
                ok(Box::pin(c.twin_links.links(c)).await?)
            }
            methods::TWIN_UNLINK => ok(Box::pin(c.twin_links.unlink(c, caller, params(p)?)).await?),
            methods::NODE_TWIN_LINK_CODE => {
                crate::twin::human(caller)?;
                ok(c.peers.twin_link_code(caller).await?)
            }
            methods::TWIN_SET => ok(Box::pin(crate::twin::set(c, caller, params(p)?)).await?),
            methods::TWIN_WAKE => ok(crate::twin::wake(c, caller).await?),
            methods::TWIN_DRY_RUN => ok(Box::pin(crate::twin::dry_run(c, caller)).await?),
            methods::TWIN_RUNS => ok(anycon_protocol::TwinRunsResult {
                runs: c
                    .store
                    .twin_runs("local", params(p)?)
                    .await
                    .map_err(|_| err(ErrorCode::Internal, "twin storage error"))?,
            }),
            methods::TWIN_STATS => ok(crate::twin::stats(c, params(p)?).await?),
            methods::TWIN_DELETE_RUNS => ok(crate::twin::delete_runs(c, caller, params(p)?).await?),
            methods::TWIN_QUESTIONS => {
                let p: anycon_protocol::TwinQuestionsParams = params(p)?;
                ok(anycon_protocol::TwinQuestionsResult {
                    questions: c
                        .store
                        .twin_questions("local", p.open_only.unwrap_or(true))
                        .await
                        .map_err(|_| err(ErrorCode::Internal, "twin storage error"))?,
                })
            }
            methods::TWIN_ANSWER => ok(Box::pin(crate::twin::answer(c, caller, params(p)?)).await?),
            // ---------------- node ----------------
            methods::NODE_INFO => {
                let mut info = self.node_info();
                if caller.is_twin_device() || caller.is_mirror_device() {
                    trim_device_node_info(&mut info);
                } else {
                    info.direct = c.direct.info();
                }
                ok(info)
            }
            methods::NODE_DIRECT_OPEN => {
                if !p.is_null() && !p.as_object().is_some_and(serde_json::Map::is_empty) {
                    return Err(err(ErrorCode::Invalid, "node.direct_open takes no parameters"));
                }
                ok(c.direct.open(self, caller).await?)
            }
            methods::NODE_DIRECT_CLOSE => {
                let p: NodeDirectCloseParams = params(p)?;
                c.direct.close(self, caller, p.trial_only == Some(true), (client.conn_id, id)).await?;
                ok(Empty {})
            }
            methods::NODE_UPDATE => {
                if !p.is_null() && !p.as_object().is_some_and(serde_json::Map::is_empty) {
                    return Err(err(ErrorCode::Invalid, "node.update takes no parameters"));
                }
                ok(c.installer
                    .trigger(c, caller, crate::update::Trigger::Remote, c.updates.known_version())
                    .map_err(update_error)?)
            }
            methods::NODE_UPDATE_CHECK => {
                if !p.is_null() && !p.as_object().is_some_and(serde_json::Map::is_empty) {
                    return Err(err(ErrorCode::Invalid, "node.update_check takes no parameters"));
                }
                // 机器的主人关了检查，远程设备不能替他打开：不碰网络
                if c.updates.off_reason().is_some() {
                    return Err(update_error(crate::update::install_error(
                        anycon_protocol::UpdateReason::CheckDisabled,
                    )));
                }
                // 60 秒内（定期或手动）查过就只回当前状态；节流在检查器的锁里判断，并发的请求只会请求一次
                tracing::info!(device = %caller.device_id, "remote update check requested");
                c.updates.check_now_unless_recent().await.map_err(|_| {
                    update_error(crate::update::install_error(anycon_protocol::UpdateReason::CheckFailed))
                })?;
                ok(anycon_protocol::NodeUpdateChanged {
                    update: c.installer.status_in(c),
                    update_available: c.updates.available(),
                })
            }
            local_methods::UPDATE_CHECK | local_methods::UPDATE => {
                if !caller.local {
                    return Err(err(ErrorCode::Forbidden, "local socket required"));
                }
                if method == local_methods::UPDATE_CHECK {
                    let latest = c.updates.check_manually().await.map_err(|_| {
                        update_error(crate::update::install_error(anycon_protocol::UpdateReason::CheckFailed))
                    })?;
                    return ok(latest.map(|v| v.to_string()));
                }
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct LocalUpdate {
                    version: String,
                    #[serde(default)]
                    now: bool,
                    #[serde(default)]
                    claim: bool,
                }
                let request: LocalUpdate = params(p)?;
                let version = c
                    .updates
                    .manual_version()
                    .filter(|v| Some(*v) == crate::update::Version::parse_strict(&request.version));
                ok(c.installer
                    .trigger(
                        c,
                        caller,
                        crate::update::Trigger::Local { now: request.now, claim: request.claim },
                        version,
                    )
                    .map_err(update_error)?)
            }
            methods::NODE_DEVICES => ok(NodeDevicesResult { devices: c.peers.list() }),
            methods::NODE_REVOKE_DEVICE => {
                let p: NodeRevokeDeviceParams = params(p)?;
                let device_id = c
                    .peers
                    .resolve(&p.device_id)
                    .ok_or_else(|| err(ErrorCode::NotFound, format!("device {} is not paired", p.device_id)))?;
                let record = c.peers.record(&device_id);
                let hub_notified = if record.as_ref().is_some_and(|r| r.kind == anycon_protocol::DeviceKind::Mirror) {
                    Box::pin(mirror::runs::revoke(c, &device_id, caller, client.conn_id, id)).await?
                } else {
                    c.peers.revoke(&device_id, caller, client.conn_id, id).await?
                };
                c.audit
                    .record(caller, "node.revoke_device", Some(&device_id), json!({ "hub_notified": hub_notified }))
                    .await;
                if let Some(row) = record {
                    use anycon_protocol::{DeviceKind, SecurityEventKind};
                    let event = match row.kind {
                        DeviceKind::Twin => {
                            c.audit
                                .record(caller, "twin.unlinked", Some(&device_id), json!({ "name": row.name }))
                                .await;
                            Some(SecurityEventKind::TwinUnlinked)
                        }
                        DeviceKind::Mirror => {
                            c.audit.record(caller, "mirror.source_unlinked", Some(&device_id), json!({})).await;
                            Some(SecurityEventKind::MirrorSourceUnlinked)
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        c.peers.link_security_event(event, &device_id, &row.name, Some(&caller.device_id));
                    }
                }
                ok(Empty {})
            }
            methods::NODE_PAIR_BEGIN => {
                let p: NodePairBeginParams = params(p)?;
                ok(c.peers.pair_begin(caller, p.long).await?)
            }
            // ---------------- 账号内接入（ADR-36，daemon.md § 15.1）：本机 socket 上同样可用，set_by 记 "local" ----------------
            methods::NODE_ENROLL_LIST => ok(c.enroll.list()),
            methods::NODE_ENROLL_APPROVE => {
                let p: NodeEnrollApproveParams = params(p)?;
                ok(Box::pin(c.enroll.approve(caller, p)).await?)
            }
            methods::NODE_ENROLL_DENY => {
                let p: NodeEnrollIdParams = params(p)?;
                Box::pin(c.enroll.deny(caller, &p.enroll_id)).await?;
                ok(Empty {})
            }
            methods::NODE_ENROLL_CODE => ok(Box::pin(c.enroll.make_code(caller)).await?),
            methods::NODE_ENROLL_STATUS => ok(Box::pin(c.enroll.status()).await?),
            methods::NODE_SET_ENROLL_PASSWORD => {
                let p: NodeSetEnrollPasswordParams = params(p)?;
                Box::pin(c.enroll.change_password(caller, p)).await?;
                ok(Empty {})
            }
            methods::NODE_SET_ENROLL_ENABLED => {
                let p: NodeSetEnrollEnabledParams = params(p)?;
                Box::pin(c.enroll.set_enabled(caller, &c.paths, p)).await?;
                ok(Empty {})
            }
            methods::NODE_STATS => ok(self.node_stats().await),
            methods::NODE_DOCTOR => ok(anycon_protocol::NodeDoctorResult {
                checks: crate::doctor::run(&c.paths, &c.config.get(), Some(c)).await,
            }),
            methods::NODE_AUDIT => {
                let p: NodeAuditParams = params(p)?;
                let entries =
                    c.audit.query(p.since_ms, p.device_id.as_deref(), p.limit.unwrap_or(100).clamp(1, 1000)).await;
                ok(NodeAuditResult { entries })
            }
            methods::NODE_SET_AGENT_DEFAULTS => {
                let p: NodeSetAgentDefaultsParams = params(p)?;
                c.agents.set_defaults(&p).await?;
                let dangerous = match (&p.mode, c.agents.info(&p.agent)) {
                    (Some(m), Some(info)) => c.agents.is_dangerous_mode(&p.agent, &info, m),
                    _ => false,
                };
                c.audit
                    .record(
                        caller,
                        "node.set_agent_defaults",
                        Some(&p.agent),
                        json!({ "model": p.model, "thinking": p.thinking, "mode": p.mode, "dangerous": dangerous }),
                    )
                    .await;
                c.audit
                    .record(caller, "config.changed", Some(&format!("agents.{}.default_*", p.agent)), json!({}))
                    .await;
                ok(Empty {})
            }
            methods::NODE_GET_CONFIG => {
                let p: NodeGetConfigParams = params(p)?;
                ok(crate::remote_config::get(c, p).await)
            }
            methods::NODE_SET_CONFIG => {
                let p: NodeSetConfigParams = params(p)?;
                ok(crate::remote_config::set(c, caller, p).await?)
            }
            methods::NODE_SET_JUDGE_BACKEND => {
                let p: NodeSetJudgeBackendParams = params(p)?;
                ok(crate::remote_judge::set(c, caller, p).await?)
            }
            methods::NODE_DELETE_JUDGE_BACKEND => {
                let p: NodeDeleteJudgeBackendParams = params(p)?;
                ok(crate::remote_judge::delete(c, caller, p).await?)
            }
            methods::NODE_LOGS => {
                let p: NodeLogsParams = params(p)?;
                let dir = c.paths.logs_dir();
                // 读文件（最多扫描几 MiB），放进阻塞线程
                let r = tokio::task::spawn_blocking(move || crate::logtail::read(&dir, &p))
                    .await
                    .map_err(|e| err(ErrorCode::Internal, format!("cannot read the logs: {e}")))?;
                ok(r)
            }

            // ---------------- agent ----------------
            methods::AGENT_LIST => {
                let mut p: AgentListParams = params(p)?;
                if caller.is_twin_device() {
                    // 重新探测会起 agent 的命令行工具：Twin 设备只读现有的结果
                    p.refresh = false;
                }
                let mut list = c.agents.handle_list(p).await;
                if caller.is_twin_device() {
                    // Twin 设备不需要 agent 命令行工具在这台机器上的路径
                    list.agents.iter_mut().for_each(|a| a.path = None);
                }
                ok(list)
            }
            methods::AGENT_USAGE => {
                let p: AgentUsageParams = params(p)?;
                ok(c.agents.handle_usage(p))
            }
            methods::AGENT_DIAGNOSE => {
                let p: AgentDiagnoseParams = params(p)?;
                ok(c.agents.diagnose(&p.id).await?)
            }

            // ---------------- workspace ----------------
            methods::WORKSPACE_LIST => {
                let active = c.sessions.active_counts().await;
                ok(c.workspace.list(&active).await)
            }
            methods::WORKSPACE_CREATE => {
                let p: WorkspaceCreateParams = params(p)?;
                c.workspace.create(&p.name, p.git_init, p.root.as_deref()).await?;
                c.audit
                    .record(
                        caller,
                        "workspace.create",
                        Some(&p.name),
                        json!({ "git_init": p.git_init, "root": p.root }),
                    )
                    .await;
                ok(c.workspace.project(&p.name, 0).await?)
            }
            methods::WORKSPACE_CLONE => {
                let p: WorkspaceCloneParams = params(p)?;
                let job_id = c.workspace.clone_start(&p.url, p.name.as_deref(), p.root.as_deref()).await?;
                c.audit
                    .record(
                        caller,
                        "workspace.clone",
                        p.name.as_deref(),
                        json!({ "url": p.url, "job_id": job_id, "root": p.root }),
                    )
                    .await;
                ok(JobStarted { job_id })
            }
            methods::WORKSPACE_RENAME => {
                let p: WorkspaceRenameParams = params(p)?;
                // 检查「项目忙」和给 worktree 会话标 git 忙是一个整体；改名、`git worktree repair`（worktree 的 `.git` 文件和
                // 主仓库里的记录都是绝对路径）都做完之后才让会话看到新名字（ADR-34）
                let marked = c.sessions.begin_project_rename(&p.from).await?;
                if let Err(e) = c.workspace.rename(&p.from, &p.to).await {
                    c.sessions.abort_project_rename(&marked).await;
                    return Err(e);
                }
                c.sessions.finish_project_rename(&marked, &p.from, &p.to).await;
                c.audit.record(caller, "workspace.rename", Some(&p.from), json!({ "to": p.to })).await;
                ok(RenamedProject { from: p.from, to: p.to })
            }
            methods::WORKSPACE_LINK => {
                let p: WorkspaceLinkParams = params(p)?;
                let project = c.workspace.link(&p.path, p.name.as_deref()).await?;
                // 同一个目录之前的会话（解除关联后换个名字关联回来）跟着改成新名字，旧会话可以继续
                let adopted = c.sessions.adopt_orphans(&project.path, &project.name).await;
                // 审计记 canonical 路径（不是客户端传来的原文）
                c.audit
                    .record(
                        caller,
                        "workspace.link",
                        Some(&project.name),
                        json!({ "path": project.path, "adopted_sessions": adopted }),
                    )
                    .await;
                ok(project)
            }
            methods::WORKSPACE_UNLINK => {
                let p: WorkspaceNameParams = params(p)?;
                // 不是关联项目的 `invalid` 在 `Workspace::unlink` 里，先于运行的占用判断：这里只对关联项目查
                if c.workspace.is_linked(&p.name) {
                    c.sessions.check_project_free_of_runs(&p.name).await?;
                }
                // 「是不是关联项目」「有没有运行中的会话」「删除登记」在 Workspace 的同一把锁里
                let sessions = c.sessions.clone();
                let (name, path) =
                    c.workspace.unlink(&p.name, |name| async move { sessions.project_running(&name).await }).await?;
                // 锁释放前后才开始的 turn 取消掉，空闲的 agent 进程收掉
                c.sessions.release_project(&name).await;
                c.audit.record(caller, "workspace.unlink", Some(&name), json!({ "path": path })).await;
                ok(Empty {})
            }
            methods::WORKSPACE_BROWSE => {
                // 只列目录名，不读文件内容，不进审计
                let p: WorkspaceBrowseParams = params(p)?;
                ok(c.workspace.browse(p.path.as_deref(), p.show_hidden).await?)
            }
            methods::WORKSPACE_TRASH => {
                let p: WorkspaceNameParams = params(p)?;
                // 关联的目录永远不移动、不删除：先于 busy 检查，给出明确的 invalid
                c.workspace.ensure_not_linked_for_trash(&p.name)?;
                c.sessions.check_project_free_of_runs(&p.name).await?;
                c.sessions.check_project_idle(&p.name).await?;
                // worktree 在项目目录里，会跟着进回收站：还有没归档的 worktree 会话时不行
                c.sessions.check_project_free_of_worktree_sessions(&p.name).await?;
                // 确定不拒绝了才收空闲的进程
                c.sessions.release_idle_project(&p.name).await?;
                let entry: TrashEntry = c.workspace.trash(&p.name).await?;
                c.audit.record(caller, "workspace.trash", Some(&p.name), json!({ "trash_id": entry.id })).await;
                ok(entry)
            }
            methods::WORKSPACE_TRASH_LIST => ok(WorkspaceTrashListResult { entries: c.workspace.trash_list().await }),
            methods::WORKSPACE_RESTORE => {
                let p: WorkspaceTrashIdParams = params(p)?;
                let name = c.workspace.restore(&p.id).await?;
                c.worktrees.repair_project(&name).await;
                c.audit.record(caller, "workspace.restore", Some(&name), json!({ "trash_id": p.id })).await;
                ok(c.workspace.project(&name, 0).await?)
            }
            methods::WORKSPACE_PURGE => {
                let p: WorkspaceTrashIdParams = params(p)?;
                c.workspace.purge(&p.id).await?;
                c.audit.record(caller, "workspace.purge", Some(&p.id), json!({})).await;
                ok(Empty {})
            }
            methods::WORKSPACE_BRANCHES => {
                let p: WorkspaceBranchesParams = params(p)?;
                let dir = c.workspace.project_path(&p.project)?;
                ok(Box::pin(c.worktrees.branches(&dir)).await?)
            }
            methods::WORKSPACE_WORKTREES => {
                let p: WorkspaceWorktreesParams = params(p)?;
                ok(Box::pin(c.sessions.worktrees(p)).await?)
            }
            methods::WORKSPACE_REMOVE_WORKTREE => {
                let p: WorkspaceRemoveWorktreeParams = params(p)?;
                Box::pin(c.sessions.remove_worktree(caller, p)).await?;
                ok(Empty {})
            }
            methods::JOB_CANCEL => {
                let p: JobCancelParams = params(p)?;
                c.workspace.cancel_job(&p.job_id)?;
                ok(Empty {})
            }

            // ---------------- fs ----------------
            methods::FS_LIST => {
                let p: FsListParams = params(p)?;
                ok(c.workspace.fs_list(&p.path).await?)
            }
            methods::FS_READ => {
                let p: FsReadParams = params(p)?;
                let r = c.workspace.fs_read_as(&p.path, p.max_bytes, p.encoding, p.offset).await?;
                c.audit.record_file_read(caller, methods::FS_READ, &p.path, r.bytes).await;
                ok(r)
            }

            // ---------------- session ----------------
            methods::SESSION_LIST => {
                let p: SessionListParams = params(p)?;
                ok(c.sessions.list(p).await)
            }
            methods::SESSION_GET => {
                let p: SessionIdParams = params(p)?;
                ok(c.sessions.get_summary(&p.session_id).await?)
            }
            methods::SESSION_CREATE => {
                let p: SessionCreateParams = params(p)?;
                let summary = c.sessions.create(caller, p.clone()).await?;
                let dangerous = match (&summary.settings.mode, c.agents.info(&summary.agent)) {
                    (Some(m), Some(info)) => c.agents.is_dangerous_mode(&summary.agent, &info, m),
                    _ => false,
                };
                c.audit
                    .record(
                        caller,
                        "session.create",
                        Some(&summary.id),
                        json!({ "agent": summary.agent, "project": summary.project, "model": summary.settings.model, "thinking": summary.settings.thinking, "mode": summary.settings.mode, "dangerous": dangerous, "with_prompt": p.prompt.is_some(), "env_keys": p.settings.env.keys().collect::<Vec<_>>(), "origin_session": summary.origin_session }),
                    )
                    .await;
                ok(summary)
            }
            methods::SESSION_REWIND_CHECK => {
                let p: anycon_protocol::SessionRewindCheckParams = params(p)?;
                ok(c.sessions.rewind_check(p).await?)
            }
            methods::SESSION_REWIND => {
                let p: anycon_protocol::SessionRewindParams = params(p)?;
                let result = Box::pin(c.sessions.rewind(caller, &p)).await;
                let error = result.as_ref().err().and_then(|e| e.data.as_ref());
                let partial = error.is_some_and(|d| d.partial == Some(true));
                let files_only = error.is_some_and(|d| d.rewind_result.is_some());
                if result.is_ok() || partial || files_only {
                    let detail = if result.is_ok() {
                        json!({"scope": p.scope})
                    } else {
                        json!({"scope": p.scope, "partial": partial, "files_restored": files_only, "reason": error.and_then(|d| d.reason.as_deref())})
                    };
                    c.audit.record(caller, method, Some(&p.session_id), detail).await;
                }
                ok(result?)
            }
            methods::SESSION_FORK_CHECK => {
                let p: anycon_protocol::SessionForkCheckParams = params(p)?;
                ok(c.sessions.fork_check(p).await?)
            }
            methods::SESSION_FORK => {
                let p: SessionForkParams = params(p)?;
                let with_prompt = p.prompt.is_some();
                let at_turn = p.at_turn;
                let summary = Box::pin(c.sessions.fork_session(caller, p)).await?;
                let dangerous = match (&summary.settings.mode, c.agents.info(&summary.agent)) {
                    (Some(m), Some(info)) => c.agents.is_dangerous_mode(&summary.agent, &info, m),
                    _ => false,
                };
                c.audit
                    .record(
                        caller,
                        "session.fork",
                        Some(&summary.id),
                        json!({ "source": summary.forked_from, "at_turn": at_turn, "agent": summary.agent, "project": summary.project, "model": summary.settings.model, "thinking": summary.settings.thinking, "mode": summary.settings.mode, "dangerous": dangerous, "with_prompt": with_prompt, "env_keys": summary.settings.env.keys().collect::<Vec<_>>() }),
                    )
                    .await;
                ok(summary)
            }
            methods::SESSION_IMPORT_LIST => {
                let p: SessionImportListParams = params(p)?;
                ok(c.sessions.import_list(p, native_query.expect("native query admitted")).await?)
            }
            methods::SESSION_IMPORT => {
                let p: SessionImportParams = params(p)?;
                let summary = c.sessions.import_native(p, native_query.expect("native query admitted")).await?;
                let dangerous = match (&summary.settings.mode, c.agents.info(&summary.agent)) {
                    (Some(m), Some(info)) => c.agents.is_dangerous_mode(&summary.agent, &info, m),
                    _ => false,
                };
                c.audit
                    .record(
                        caller,
                        "session.import",
                        Some(&summary.id),
                        json!({ "source": summary.imported_from, "agent": summary.agent, "project": summary.project, "model": summary.settings.model, "thinking": summary.settings.thinking, "mode": summary.settings.mode, "dangerous": dangerous, "env_keys": summary.settings.env.keys().collect::<Vec<_>>() }),
                    )
                    .await;
                ok(summary)
            }
            methods::SESSION_SEND => {
                let p: SessionSendParams = params(p)?;
                if !c.config.get().mirror.target {
                    let session = c.sessions.get_summary(&p.session_id).await;
                    if let Ok(session) = session {
                        if session.agent.contains('@') {
                            return Err(crate::sessions::unavailable(&AgentStatus::Disabled, &session.agent));
                        }
                    }
                }
                let len = p.content.chars().count();
                let sid = p.session_id.clone();
                let r = c.sessions.send(caller, p).await?;
                if !r.duplicate {
                    c.audit.record(caller, "session.send", Some(&sid), json!({ "chars": len })).await;
                }
                ok(r)
            }
            methods::SESSION_CANCEL => {
                let p: SessionIdParams = params(p)?;
                c.sessions.cancel(&p.session_id).await?;
                c.audit.record(caller, "session.cancel", Some(&p.session_id), json!({})).await;
                ok(Empty {})
            }
            methods::SESSION_ALLOW_ACCOUNT_SWITCH => {
                let p: SessionIdParams = params(p)?;
                // 把对话交给另一个账号要人来定；Twin 设备已经被分发处的白名单拦下
                if caller.is_mcp() {
                    return Err(RpcError::new(ErrorCode::Forbidden, "a person has to confirm the account switch"));
                }
                c.sessions.allow_account_switch(&p.session_id).await?;
                c.audit.record(caller, method, Some(&p.session_id), json!({})).await;
                ok(Empty {})
            }
            methods::SESSION_TASK_STOP => {
                let p: anycon_protocol::SessionTaskParams = params(p)?;
                let sid = p.session_id.clone();
                c.sessions.task_stop(p).await?;
                c.audit.record(caller, method, Some(&sid), json!({})).await;
                ok(Empty {})
            }
            methods::SESSION_TASK_OUTPUT => {
                let p: anycon_protocol::SessionTaskParams = params(p)?;
                ok(c.sessions.task_output(p).await?)
            }
            methods::SESSION_SET_SETTINGS => {
                let p: SessionSetSettingsParams = params(p)?;
                let sid = p.session_id.clone();
                let requested = p.settings.clone();
                let cleared = p.clear.clone();
                let (r, dangerous) = c.sessions.set_settings(p).await?;
                c.audit.record(caller, "session.set_settings", Some(&sid), json!({ "model": requested.model, "thinking": requested.thinking, "mode": requested.mode, "dangerous": dangerous, "env_keys": requested.env.keys().collect::<Vec<_>>(), "cleared": cleared })).await;
                ok(r)
            }
            methods::SESSION_WATCH => {
                let p: anycon_protocol::SessionWatchParams = params(p)?;
                c.sessions.get_summary(&p.session_id).await?;
                client.watch(&p.session_id, p.rewind_events).map_err(|_| {
                    err(
                        ErrorCode::Invalid,
                        format!("a client can watch at most {} sessions", crate::clients::MAX_WATCHES),
                    )
                })?;
                c.sessions.note_watched(&p.session_id);
                ok(Empty {})
            }
            methods::SESSION_UNWATCH => {
                let p: SessionIdParams = params(p)?;
                client.unwatch(&p.session_id);
                ok(Empty {})
            }
            methods::SESSION_HISTORY => {
                let p: SessionHistoryParams = params(p)?;
                ok(c.sessions.history(p).await?)
            }
            methods::SESSION_RENAME => {
                let p: SessionRenameParams = params(p)?;
                c.sessions.rename(&p.session_id, p.title).await?;
                ok(Empty {})
            }
            methods::SESSION_ARCHIVE => {
                // 只带 `session_id` 的旧请求照常合法（处置方式缺省 auto；没有 worktree 的会话不看它）
                let p: SessionArchiveParams = params(p)?;
                Box::pin(c.sessions.archive(caller, p)).await?;
                ok(Empty {})
            }
            methods::SESSION_UNARCHIVE => {
                let p: SessionIdParams = params(p)?;
                Box::pin(c.sessions.unarchive(&p.session_id)).await?;
                ok(Empty {})
            }
            methods::SESSION_SET_MARKS => {
                let p: SessionSetMarksParams = params(p)?;
                c.sessions.set_marks(p).await?;
                ok(Empty {})
            }
            methods::SESSION_MARK_READ => {
                let p: SessionMarkReadParams = params(p)?;
                c.sessions.mark_read(&p.session_id, p.seq).await?;
                ok(Empty {})
            }
            methods::SESSION_DELETE => {
                let p: SessionDeleteParams = params(p)?;
                let (sid, disposal, delete_branch) = (p.session_id.clone(), p.worktree, p.delete_branch);
                Box::pin(c.sessions.delete_with(caller, p)).await?;
                c.audit
                    .record(
                        caller,
                        "session.delete",
                        Some(&sid),
                        json!({ "worktree": disposal, "delete_branch": delete_branch }),
                    )
                    .await;
                ok(Empty {})
            }
            methods::SESSION_GIT_STATUS => {
                let p: SessionGitStatusParams = params(p)?;
                ok(Box::pin(c.sessions.git_status(p)).await?)
            }
            methods::SESSION_DIFF => {
                let p: SessionDiffParams = params(p)?;
                ok(Box::pin(c.sessions.diff(p)).await?)
            }
            methods::SESSION_READ_FILE => {
                let p: anycon_protocol::SessionReadFileParams = params(p)?;
                let (r, path) = c.sessions.read_file(p).await?;
                c.audit.record_file_read(caller, methods::SESSION_READ_FILE, &path, r.bytes).await;
                ok(r)
            }
            methods::SESSION_SYNC_BASE => {
                let p: SessionSyncBaseParams = params(p)?;
                ok(Box::pin(c.sessions.sync_base(caller, p)).await?)
            }
            methods::SESSION_RESTART => {
                let p: SessionIdParams = params(p)?;
                c.sessions.restart(&p.session_id).await?;
                ok(Empty {})
            }
            methods::SESSION_SEARCH => {
                let p: SessionSearchParams = params(p)?;
                ok(SessionSearchResult { hits: c.sessions.search(p).await? })
            }
            methods::SESSION_PROMOTE => {
                let p: SessionPromoteParams = params(p)?;
                c.sessions.promote(p.clone()).await?;
                c.audit
                    .record(caller, "workspace.create", Some(&p.name), json!({ "promoted_from": p.session_id }))
                    .await;
                ok(Empty {})
            }

            // ---------------- 清单（daemon.md § 21）：title / body 是用户内容，不进日志和审计 ----------------
            methods::TODO_LIST => {
                let p: TodoListParams = params(p)?;
                ok(crate::todos::list(c, caller, p).await?)
            }
            methods::TODO_GET => {
                let p: TodoIdParams = params(p)?;
                ok(crate::todos::get(c, p).await?)
            }
            methods::TODO_ADD => {
                let p: TodoAddParams = params(p)?;
                ok(crate::todos::add(c, caller, p).await?)
            }
            methods::TODO_UPDATE => {
                let p: TodoUpdateParams = params(p)?;
                ok(crate::todos::update(c, caller, p).await?)
            }
            methods::TODO_REPEAT_NOW => {
                let p: TodoIdParams = params(p)?;
                ok(crate::todo_repeat::repeat_now(c, caller, p).await?)
            }
            methods::TODO_DELETE => {
                let p: TodoDeleteParams = params(p)?;
                crate::todos::delete(c, caller, p).await?;
                ok(Empty {})
            }
            methods::TODO_REPEAT_PREVIEW => ok(crate::todo_state::repeat_preview(c, caller, params(p)?).await?),

            // ---------------- 周期项的跨次状态（daemon.md § 26.11）：键和值是用户内容，不进日志和审计 ----------------
            methods::TODO_STATE_GET => ok(crate::todo_state::get(c, caller, params(p)?).await?),
            methods::TODO_STATE_SET => ok(crate::todo_state::set(c, caller, params(p)?).await?),
            methods::TODO_STATE_DELETE => ok(crate::todo_state::delete(c, caller, params(p)?).await?),
            methods::TODO_STATE_LIST => ok(crate::todo_state::list(c, caller, params(p)?).await?),
            methods::TODO_STATE_UNSEEN => ok(crate::todo_state::unseen(c, caller, params(p)?).await?),
            methods::TODO_STATE_CLEAR => ok(crate::todo_state::clear(c, caller, params(p)?).await?),

            // ---------------- 派发（daemon.md § 22）：「经过」里的 text 是会话内容，不进日志和审计 ----------------
            methods::TODO_DISPATCH_PREVIEW => {
                let p: TodoDispatchPreviewParams = params(p)?;
                ok(crate::todo_dispatch::dispatch_preview(c, caller, p).await?)
            }
            methods::TODO_DISPATCH => {
                let p: TodoDispatchParams = params(p)?;
                ok(crate::todo_dispatch::dispatch(c, caller, p).await?)
            }
            methods::TODO_HISTORY => {
                let p: TodoHistoryParams = params(p)?;
                ok(crate::todo_dispatch::history(c, p).await?)
            }

            // ---------------- 决策档案（daemon.md § 23）：规则的 text 是用户内容，不进日志和审计 ----------------
            methods::RULE_EXTRACT => {
                let p: anycon_protocol::RuleExtractParams = params(p)?;
                ok(c.extractor.start(c, caller, &p.session_id, anycon_protocol::ExtractTrigger::Manual).await?)
            }
            methods::RULE_EXTRACT_RUNS => ok(crate::rule_extract::runs(c, params(p)?).await?),
            methods::RULE_LIST => {
                let p: RuleListParams = params(p)?;
                ok(crate::rules::list(c, p).await?)
            }
            methods::RULE_ADD => {
                let p: RuleAddParams = params(p)?;
                ok(crate::rules::add(c, caller, p).await?)
            }
            methods::RULE_UPDATE => {
                let p: RuleUpdateParams = params(p)?;
                ok(crate::rules::update(c, caller, p).await?)
            }
            methods::RULE_DELETE => {
                let p: RuleDeleteParams = params(p)?;
                crate::rules::delete(c, caller, p).await?;
                ok(Empty {})
            }
            methods::RULE_PREVIEW => {
                let p: RulePreviewParams = params(p)?;
                ok(crate::rules::preview(c, p).await?)
            }

            // ---------------- 流程（daemon.md § 30）：流程的 name、title、prompt 等是用户内容，不进日志和审计 ----------------
            methods::FLOW_CHECKS => ok(crate::flows::checks::list(c, flow_params(p)?).await?),
            methods::FLOW_DRAFT => {
                crate::flows::control::human(caller)?;
                if !p["description"].is_string() {
                    return Err(crate::flows::rpc::invalid("description", "format", "invalid params"));
                }
                let mut result = ok(Box::pin(crate::flows::draft::draft(c, caller, flow_params(p)?)).await?)?;
                // Flow.id 在反序列化时缺省为空串，只有起草的响应在线路上不带这个字段。
                if let Some(flow) = result.get_mut("flow").and_then(Value::as_object_mut) {
                    flow.remove("id");
                }
                Ok(result)
            }
            methods::FLOW_LIST => ok(crate::flows::rpc::list(c).await?),
            methods::FLOW_GET => {
                let p: anycon_protocol::FlowIdParams = flow_params(p)?;
                ok(crate::flows::rpc::get(c, p).await?)
            }
            methods::FLOW_VALIDATE => {
                let p: anycon_protocol::FlowValidateParams = flow_params(p)?;
                ok(crate::flows::rpc::validate(p))
            }
            methods::FLOW_PUT => {
                let p: anycon_protocol::FlowPutParams = flow_params(p)?;
                ok(crate::flows::rpc::put(c, caller, p).await?)
            }
            methods::FLOW_DELETE => {
                let p: anycon_protocol::FlowIdParams = flow_params(p)?;
                crate::flows::rpc::delete(c, caller, p).await?;
                ok(Empty {})
            }

            methods::FLOW_START => {
                let p: anycon_protocol::FlowStartParams = flow_params(p)?;
                ok(crate::flows::start::start(c, caller, p).await?)
            }
            methods::FLOW_RUNS => {
                let p: anycon_protocol::FlowRunsParams = flow_params(p)?;
                ok(crate::flows::runs::runs(c, p).await?)
            }
            methods::FLOW_RUN_GET => {
                let p: anycon_protocol::FlowRunGetParams = flow_params(p)?;
                ok(crate::flows::runs::run_get(c, p).await?)
            }
            methods::FLOW_RUN_PAUSE => {
                let p: anycon_protocol::FlowRunIdParams = flow_params(p)?;
                ok(crate::flows::control::run_pause(c, caller, p).await?)
            }
            methods::FLOW_RUN_RESUME => {
                let p: anycon_protocol::FlowRunResumeParams = flow_params(p)?;
                ok(crate::flows::control::run_resume(c, caller, p).await?)
            }
            methods::FLOW_GATE_ANSWER => {
                crate::flows::control::human(caller)?;
                // 停止不读取任何回答，连字段类型也忽略；放行的类型错误只指出字段，不回显值（§ 30.9）。
                let mut p = p;
                let stop = p["decision"] == "stop";
                if let Some(obj) = p.as_object_mut() {
                    for field in ["approved", "choice", "answer"] {
                        if stop {
                            obj.remove(field);
                        } else if let Some(v) = obj.get(field) {
                            let valid = if field == "approved" { v.is_array() } else { v.is_string() };
                            if !v.is_null() && !valid {
                                return Err(crate::flows::rpc::invalid(field, "shape", "invalid gate answer"));
                            }
                        }
                    }
                }
                let p: anycon_protocol::FlowGateAnswerParams = flow_params(p)?;
                ok(crate::flows::control::gate_answer(c, caller, p).await?)
            }
            methods::FLOW_RUN_CANCEL => {
                let p: anycon_protocol::FlowRunIdParams = flow_params(p)?;
                ok(crate::flows::runs::run_cancel(c, caller, p).await?)
            }
            methods::FLOW_CONFIG_GET => ok(crate::flows::runs::config_get(c).await?),
            methods::FLOW_CONFIG_SET => {
                let p: anycon_protocol::FlowConfigSetParams = flow_params(p)?;
                ok(crate::flows::runs::config_set(c, caller, p).await?)
            }

            // ---------------- 预览（ADR-39，daemon.md § 19）----------------
            methods::PREVIEW_OPEN => {
                let p: PreviewOpenParams = params(p)?;
                ok(c.preview.open(caller, p).await?)
            }
            methods::PREVIEW_CLOSE => {
                let p: PreviewCloseParams = params(p)?;
                c.preview.close(caller, p).await?;
                ok(Empty {})
            }
            methods::PREVIEW_LIST => ok(c.preview.list().await?),
            methods::PREVIEW_PORTS => {
                let p: PreviewPortsParams = params(p)?;
                ok(c.preview.ports(p).await?)
            }

            methods::PREVIEW_SET_PORT_ALLOWED => {
                let p: PreviewSetPortAllowedParams = params(p)?;
                ok(crate::remote_ports::set_port_allowed(c, caller, p).await?)
            }

            // ---------------- blob（附件，ADR-35；不进审计：量大、没有安全意义）----------------
            // 镜像设备经这几个方法只碰得到它自己的检查 bundle（§ 30.22），碰不到普通的 blob
            methods::BLOB_PUT_BEGIN => {
                let p: BlobPutBeginParams = params(p)?;
                match (caller.is_mirror_device(), p.purpose) {
                    (true, Some(BlobPurpose::GitBundle)) => ok(mirror::checks::put_bundle(c, caller, p).await?),
                    (true, None) => Err(mirror::mirror_device_forbidden()),
                    (false, Some(_)) => Err(mirror::not_mirror_device()),
                    (false, None) => ok(c.blobs.put_begin(&caller.device_id, p).await?),
                }
            }
            methods::BLOB_PUT_CHUNK => {
                let p: BlobPutChunkParams = params(p)?;
                if caller.is_mirror_device() {
                    c.bundles.put_chunk(&caller.device_id, p).await?;
                } else {
                    c.blobs.put_chunk(p).await?;
                }
                ok(Empty {})
            }
            methods::BLOB_PUT_END => {
                let p: BlobIdParams = params(p)?;
                if caller.is_mirror_device() {
                    ok(c.bundles.put_end(&caller.device_id, p).await?)
                } else {
                    ok(c.blobs.put_end(p).await?)
                }
            }
            methods::BLOB_GET => {
                let p: BlobGetParams = params(p)?;
                ok(c.blobs.get(p).await?)
            }
            methods::BLOB_DISCARD => {
                let p: BlobIdParams = params(p)?;
                if caller.is_mirror_device() || c.bundles.contains(&p.blob_id) {
                    c.bundles.discard(&caller.device_id, &p.blob_id)?;
                } else {
                    c.blobs.discard(p).await?;
                }
                ok(Empty {})
            }

            // ---------------- permission ----------------
            methods::PERMISSION_RESPOND => {
                let p: PermissionRespondParams = params(p)?;
                let request_id = p.request_id.clone();
                let message = p.message.clone();
                let (sid, option, switched) = c.sessions.respond_permission(caller, p).await?;
                c.audit
                    .record(
                        caller,
                        "permission.respond",
                        Some(&sid),
                        json!({ "request_id": request_id, "option_id": option, "message": message }),
                    )
                    .await;
                if let Some(sw) = switched {
                    c.audit
                        .record(
                            caller,
                            "session.set_settings",
                            Some(&sid),
                            json!({ "mode": sw.mode, "reason": "permission_approved", "dangerous": sw.dangerous }),
                        )
                        .await;
                }
                ok(Empty {})
            }
            methods::PERMISSION_LIST => {
                let p: PermissionListParams = params(p)?;
                ok(c.sessions.list_permissions(p).await)
            }

            m if m.starts_with("integration.") || m.starts_with("local.integration_") => {
                Box::pin(crate::integrations::dispatch(c, caller, m, p)).await
            }
            // ---------------- local only ----------------
            m if m.starts_with("local.") => {
                if !caller.local {
                    return Err(err(ErrorCode::Forbidden, "this method is only available on the local socket"));
                }
                self.local_method(client, m, p).await
            }

            other => {
                let mut e = err(ErrorCode::Unsupported, format!("method not found: {other}"));
                e.code = -32601;
                Err(e)
            }
        }
    }

    async fn local_method(&self, client: &Arc<ClientHandle>, method: &str, p: Value) -> RpcResult<Value> {
        let c = &self.ctx;
        match method {
            local_methods::FLOW_CHECK_SET | local_methods::FLOW_CHECK_DELETE => {
                Box::pin(crate::flows::checks::edit(c, &client.caller(), p, method == local_methods::FLOW_CHECK_DELETE))
                    .await
            }
            local_methods::STATUS => {
                let hub = c.hub_state.get();
                Ok(json!({
                    "pid": std::process::id(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol_version": PROTOCOL_VERSION,
                    "uptime_ms": c.started.elapsed().as_millis() as u64,
                    "home": c.paths.home,
                    "node_id": self.node_id(),
                    "name": c.config.get().node_name(),
                    "hub": {
                        "configured": hub.configured, "connected": hub.connected, "url": hub.url, "last_error": hub.last_error,
                        "auth_fail": hub.auth_fail, "clock_skew_ms": hub.clock_skew_ms, "device_id": hub.device_id,
                        "has_token": c.identity.device_token().is_some(),
                    },
                    "peers_online": c.peers.online_count(),
                    "env_source": c.env.source.as_str(),
                }))
            }
            local_methods::RENAME_DEVICE => {
                let device = p.get("device").and_then(Value::as_str).unwrap_or_default().to_string();
                let name = p.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let id = c
                    .peers
                    .resolve(&device)
                    .ok_or_else(|| err(ErrorCode::NotFound, format!("device {device} is not paired")))?;
                c.peers.rename(&id, &name).await?;
                Ok(json!({}))
            }
            local_methods::PAIR_OUTCOME => {
                let expires_at_ms = p
                    .get("expires_at_ms")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| err(ErrorCode::Invalid, "expires_at_ms is required"))?;
                let failed = c
                    .peers
                    .pair_failure(expires_at_ms)
                    .map(|f| json!({ "reason": f.reason.as_str(), "at_ms": f.at_ms }));
                Ok(json!({ "failed": failed }))
            }
            local_methods::EXPORT => {
                let p: crate::transfer::ExportParams = params(p)?;
                ok(crate::transfer::export::export(c, client, p).await?)
            }
            local_methods::IMPORT => {
                let p: crate::transfer::ImportParams = params(p)?;
                ok(crate::transfer::import::import(c, client, p).await?)
            }
            local_methods::SET_CLIENT => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct SetClient {
                    client: crate::clients::LocalClientKind,
                }
                let p: SetClient = params(p)?;
                if !client.set_local_kind(p.client) {
                    return Err(err(ErrorCode::Forbidden, "this connection cannot change its client kind"));
                }
                Ok(json!({ "client": p.client.as_str() }))
            }
            local_methods::CONFIG_RELOAD => {
                let changed = c.config.reload().map_err(|e| err(ErrorCode::Invalid, e.to_string()))?;
                c.direct.apply_config(self, true).await;
                // 重读之后 daemon 对 `workspace.link_roots` 的判定：被忽略的项和目录不存在的项，各带原因。
                // 这是本机 CLI 专用的本地方法，不经过 hub，可以带完整的原因（包括符号链接的真实路径）
                Ok(json!({ "changed": changed, "link_roots_unusable": c.workspace.link_roots_report().await }))
            }
            other => {
                let mut e = err(ErrorCode::Unsupported, format!("method not found: {other}"));
                e.code = -32601;
                Err(e)
            }
        }
    }

    pub fn node_id(&self) -> String {
        let c = &self.ctx;
        c.outbox
            .device_id()
            .filter(|_| c.identity.device_token().is_some())
            .or_else(|| c.identity.device_id())
            .unwrap_or_else(|| {
                format!("unpaired-{}", anycon_crypto::fingerprint(&c.identity.public()).replace(':', ""))
            })
    }

    fn node_info(&self) -> NodeInfo {
        let c = &self.ctx;
        let config = c.config.get();
        NodeInfo {
            mirror_source: mirror::scope::source_enabled(&config),
            mirror_target: config.mirror.target,
            mirror_checks: config.mirror.checks,
            transport: Some(c.config.get().transport.clone()),
            node_id: self.node_id(),
            name: c.config.get().node_name(),
            group: c.config.get().node_group(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
            platform: crate::hub::platform(),
            os: crate::node_os::cached().cloned(),
            workspace_root: Some(c.workspace.root().to_string_lossy().into_owned()),
            workspace_roots: c.workspace.roots_info(),
            capabilities: NodeCapabilities {
                integrations: true,
                mirror_source: true,
                mirror_target: true,
                workspace: true,
                fs: true,
                search: true,
                blobs: true,
                file_attachments: true,
                audit: true,
                worktree: c.worktrees.available(),
                preview: c.preview.enabled(),
                preview_dir: c.preview.enabled(),
                todo: true,
                flow: true,
                flow_routing: true,
                flow_parallel: true,
                flow_follow_up: true,
                flow_rework: true,
                dispatch_from_session: true,
                todo_run_guard: true,
                agent_usage: true,
                flow_remote_check: true,
                mirror_checks: true,
                session_fork: true,
                session_fork_at_turn: true,
                session_rewind: true,
                session_import: true,
                rules: true,
                rule_extract: true,
                twin: true,
                todo_repeat: true,
                todo_repeat_interval: true,
                todo_repeat_state: true,
                twin_stats: true,
                twin_delete_runs: true,
                session_read_file: true,
                judge_backends: true,
                preview_ports_admin: true,
                update: true,
                update_check: true,
                direct: true,
            },
            started_at_ms: c.started_at_ms,
            attachment_limits: Some(NodeAttachmentLimits {
                max_bytes: c.config.get().max_attachment_bytes(),
                max_per_message: crate::blobs::MAX_ATTACHMENTS_PER_MESSAGE as u32,
                max_message_bytes: c.blobs.message_bytes_limit(),
            }),
            // 每次现读配置（`[worktree]` 整段热加载）
            worktree: c.worktrees.available().then(|| {
                let cfg = c.config.get();
                NodeWorktreeSettings {
                    default_mode: if cfg.worktree.default == "local" {
                        SessionWorkspaceMode::Local
                    } else {
                        SessionWorkspaceMode::Worktree
                    },
                    branch_prefix: cfg.worktree.branch_prefix.clone(),
                }
            }),
            update_available: c.updates.available(),
            update: Some(c.installer.status_in(c)),
            judge: Some(c.judge.info()),
            twin_accept_links: c.config.get().twin.accept_links,
            direct: None,
        }
    }

    async fn node_stats(&self) -> NodeStats {
        let c = &self.ctx;
        let (sessions, procs) = c.sessions.counts().await;
        NodeStats {
            uptime_ms: c.started.elapsed().as_millis() as u64,
            hub_connected: c.hub_state.get().connected,
            peers_online: c.peers.online_count() as u32,
            sessions,
            agent_processes: procs,
            db_bytes: c.store.db_bytes(),
            disk_free_bytes: crate::doctor::disk_free(&c.paths.home),
        }
    }
}

/// 这些方法又慢又和别的请求没有先后依赖：不占串行队列，各自并发跑（否则 60 秒的探测会把同一客户端的
/// `permission.respond` 堵在后面）。
fn runs_detached(req: &RpcRequest) -> bool {
    match req.method.as_str() {
        methods::MIRROR_SPAWN | methods::MIRROR_SHUTDOWN | methods::MIRROR_FORGET => true,
        // 导入 bundle 要几秒；`check_get` / `check_cancel` 不用等它
        methods::MIRROR_CHECK_START => true,
        methods::AGENT_DIAGNOSE | methods::NODE_DOCTOR => true,
        // 向 anycon.ai 取版本号最长等检查器的超时：不堵同一客户端后面的请求
        methods::NODE_UPDATE_CHECK => true,
        // `lsof` / `ps` 子进程（每条最多 3 秒）：不能把同一客户端后面的请求堵住
        methods::PREVIEW_PORTS => true,
        // 原生会话发现要读磁盘或等待查询进程；导入在返回前也要完成发现。
        methods::SESSION_IMPORT_LIST | methods::SESSION_IMPORT | methods::SESSION_REWIND => true,
        // git / gh 的调用可能很慢（`gh pr view` 20 秒、fetch 120 秒）：不能把同一客户端的 `permission.respond` 堵在后面。
        // 它们不依赖和别的请求的先后（`sync_base` 靠 worktree 上的忙标记和 `send` 互斥）
        methods::SESSION_GIT_STATUS
        | methods::SESSION_DIFF
        | methods::SESSION_SYNC_BASE
        | methods::WORKSPACE_BRANCHES
        | methods::WORKSPACE_WORKTREES => true,
        // 冷缓存时 `workspace.list` 要等 git 元数据（每个项目最多 3 秒）：不能把同一客户端后面的 `session.list` /
        // `permission.list` / `permission.respond` 挡 3 秒。它前面的请求在它之前已经处理完，后面的不依赖它
        methods::WORKSPACE_LIST => true,
        methods::AGENT_LIST => req.params.get("refresh").and_then(Value::as_bool).unwrap_or(false),
        _ => false,
    }
}

/// 同一个客户端的请求按到达顺序串行处理（protocol.md § 7.3）：每个客户端一个 worker，响应经 `out` 送回。
/// 上面几个慢方法例外，见 `runs_detached`。`rx` 的发送端全部 drop 后 worker 退出。
pub fn spawn_serial_worker(
    rpc: Arc<Rpc>,
    client: Arc<ClientHandle>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<RpcRequest>,
    out: impl Fn(RpcMessage) + Send + Sync + 'static,
) -> tokio::task::JoinHandle<()> {
    let out = Arc::new(out);
    tokio::spawn(async move {
        while let Some(req) = rx.recv().await {
            if runs_detached(&req) {
                let lifecycle = matches!(
                    req.method.as_str(),
                    methods::MIRROR_SPAWN | methods::MIRROR_SHUTDOWN | methods::MIRROR_FORGET
                );
                let (rpc, client, out) = (rpc.clone(), client.clone(), out.clone());
                let mut request = Box::pin(async move {
                    let (response, spawn_ready) = rpc.prepare_response(&client, req).await;
                    out(response);
                    drop(spawn_ready);
                });
                // 同一连接的生命周期请求按到达顺序取得或排入各运行的锁，再分离慢操作。
                if !lifecycle || tokio::task::unconstrained(async { futures::poll!(&mut request) }).await.is_pending() {
                    tokio::spawn(request);
                }
            } else {
                let (response, spawn_ready) = rpc.prepare_response(&client, req).await;
                out(response);
                drop(spawn_ready);
            }
        }
    })
}

/// 把一条本机 / Noise 收到的原始字节解析为 RPC 请求（通知和响应忽略）。
pub fn parse_request(bytes: &[u8]) -> Result<Option<RpcRequest>, RpcError> {
    match RpcMessage::decode(bytes) {
        Ok(RpcMessage::Request(r)) => Ok(Some(r)),
        Ok(_) => Ok(None),
        Err(e) => Err(RpcError { code: -32700, message: format!("parse error: {e}"), data: None }),
    }
}

/// 构造解析失败时的响应（id 未知用 null 的替代：数字 0）。
pub fn parse_error_response(e: RpcError) -> RpcMessage {
    RpcMessage::error(RpcId::Num(0), e)
}
