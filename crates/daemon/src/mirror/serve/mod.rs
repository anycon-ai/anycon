//! 源节点 A 的请求白名单、运行归属和通知出口。

use std::collections::HashMap;
use std::sync::RwLock;

use anycon_protocol::{methods, DeviceKind, ErrorCode, RpcError, RpcNotification};
use serde_json::Value;

use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::store::Store;
use crate::worktree::err_reason;

pub mod bundles;
mod calls;
pub(crate) mod checks;
mod driver;
mod failures;
mod outbox;
mod status;
pub(crate) use status::StatusPushes;
pub(crate) mod runs;
pub(crate) mod scope;
mod wire;
pub mod workspace;

/// 镜像设备能调用的全部方法。
pub const ALLOWED: &[&str] = &[
    methods::NODE_INFO,
    methods::MIRROR_STATUS,
    methods::MIRROR_SPAWN,
    methods::MIRROR_SEND,
    methods::MIRROR_RESPOND,
    methods::MIRROR_CANCEL,
    methods::MIRROR_SET_SETTINGS,
    methods::MIRROR_SHUTDOWN,
    methods::MIRROR_FORGET,
    methods::MIRROR_ATTACH,
    methods::MIRROR_ACK,
    methods::MIRROR_RESULT,
    methods::MIRROR_CHECK_START,
    methods::MIRROR_CHECK_GET,
    methods::MIRROR_CHECK_CANCEL,
];

/// 镜像设备上传 bundle 用的 blob 方法（§ 30.22）。不进 [`ALLOWED`]：别的客户端照常用它们传附件。
pub const UPLOADS: &[&str] =
    &[methods::BLOB_PUT_BEGIN, methods::BLOB_PUT_CHUNK, methods::BLOB_PUT_END, methods::BLOB_DISCARD];

/// 只推给镜像设备的通知。
pub const PUSHED: &[&str] = &[
    methods::MIRROR_EVENT,
    methods::MIRROR_CALL,
    methods::MIRROR_CALL_CANCEL,
    methods::MIRROR_STATUS_CHANGED,
    methods::MIRROR_CHECK_DONE,
];

pub(crate) fn is_run_notice(method: &str) -> bool {
    matches!(method, methods::MIRROR_EVENT | methods::MIRROR_CALL | methods::MIRROR_CALL_CANCEL)
}

pub(crate) fn is_mirror_device(caller: &Caller) -> bool {
    !caller.local && caller.kind == DeviceKind::Mirror
}

pub(crate) fn mirror_device_forbidden() -> RpcError {
    err_reason(ErrorCode::Forbidden, "method or run is not available to this mirror device", "mirror_device")
}

pub(crate) fn not_mirror_device() -> RpcError {
    err_reason(ErrorCode::Forbidden, "method requires a mirror device", "not_mirror_device")
}

fn mirror_device_not_paired() -> RpcError {
    err_reason(ErrorCode::Forbidden, "mirror device is not paired", "not_paired")
}

pub(crate) fn authorize(c: &Ctx, caller: &Caller, method: &str, params: &Value) -> Result<(), RpcError> {
    if !caller.local && workspace::METHODS.contains(&method) {
        return Err(match caller.kind {
            DeviceKind::Mirror => mirror_device_forbidden(),
            DeviceKind::Twin => crate::twin_device::twin_device_forbidden(),
            _ => RpcError::new(ErrorCode::Forbidden, "workspace tools require a local socket"),
        });
    }
    if is_mirror_device(caller) {
        if !ALLOWED.contains(&method) && !UPLOADS.contains(&method) {
            return Err(mirror_device_forbidden());
        }
        // 这些方法不带 `run_id`：检查按 `check_id`、上传按 `blob_id` 在各自的处理里认归属
        let runless = UPLOADS.contains(&method)
            || matches!(
                method,
                methods::NODE_INFO
                    | methods::MIRROR_STATUS
                    | methods::MIRROR_CHECK_START
                    | methods::MIRROR_CHECK_GET
                    | methods::MIRROR_CHECK_CANCEL
            );
        if !runless {
            let run_id = params
                .get("run_id")
                .and_then(Value::as_str)
                .filter(|id| canonical_uuid(id))
                .ok_or_else(|| invalid_field("run_id"))?;
            c.clients.mirror_owners().check(run_id, &caller.device_id)?;
        }
        require_paired(c, &caller.device_id).map_err(|_| mirror_device_not_paired())?;
    } else if method != methods::NODE_INFO && ALLOWED.contains(&method) {
        return Err(not_mirror_device());
    } else if matches!(method, methods::MIRROR_SCOPE_GET | methods::MIRROR_SCOPE_SET) && !caller.is_twin_device() {
        human(caller)?;
    }
    Ok(())
}

fn require_paired(c: &Ctx, requester: &str) -> Result<(), RpcError> {
    if c.peers.record(requester).is_some_and(|record| record.kind == DeviceKind::Mirror) {
        Ok(())
    } else {
        Err(RpcError::new(ErrorCode::NotFound, "mirror device is not paired"))
    }
}

fn human(caller: &Caller) -> Result<(), RpcError> {
    if caller.is_mcp() || caller.kind == DeviceKind::Daemon {
        return Err(RpcError::new(ErrorCode::Forbidden, "method requires a human client"));
    }
    Ok(())
}

pub(crate) fn pushable(owners: &Owners, caller: &Caller, notice: &RpcNotification) -> bool {
    match (is_mirror_device(caller), PUSHED.contains(&notice.method.as_str())) {
        (true, true) if notice.method == methods::MIRROR_STATUS_CHANGED => true,
        (true, true) if notice.method == methods::MIRROR_CHECK_DONE => notice
            .params
            .get("check_id")
            .and_then(Value::as_str)
            .is_some_and(|id| owners.owns_check(id, &caller.device_id)),
        (true, true) => notice
            .params
            .get("run_id")
            .and_then(Value::as_str)
            .is_some_and(|id| owners.is_owned_by(id, &caller.device_id)),
        (false, false) => true,
        _ => false,
    }
}

/// 库是真源，内存索引供同步过滤。
#[derive(Default)]
pub(crate) struct Owners {
    runs: RwLock<HashMap<String, String>>,
    /// 还没推出结果的远程检查（`check_id` → 设备）。
    checks: RwLock<HashMap<String, String>>,
}

impl Owners {
    pub(crate) async fn load(&self, store: &Store) -> Result<(), sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, String)>("SELECT run_id, requester FROM mirror_runs")
            .fetch_all(store.pool())
            .await?;
        for (id, device) in rows {
            self.insert(id, device);
        }
        Ok(())
    }

    fn is_owned_by(&self, run_id: &str, requester: &str) -> bool {
        self.runs.read().unwrap().get(run_id).is_some_and(|owner| owner == requester)
    }

    fn check(&self, run_id: &str, requester: &str) -> Result<(), RpcError> {
        self.owned(run_id, requester).map(|_| ())
    }

    fn owned(&self, run_id: &str, requester: &str) -> Result<bool, RpcError> {
        match self.runs.read().unwrap().get(run_id) {
            Some(owner) if owner == requester => Ok(true),
            Some(_) => Err(mirror_device_forbidden()),
            None => Ok(false),
        }
    }

    fn insert(&self, run_id: String, requester: String) {
        self.runs.write().unwrap().insert(run_id, requester);
    }

    #[cfg(test)]
    pub(crate) fn insert_for_test(&self, run_id: String, requester: String) {
        self.insert(run_id, requester);
    }

    fn owns_check(&self, check_id: &str, requester: &str) -> bool {
        self.checks.read().unwrap().get(check_id).is_some_and(|owner| owner == requester)
    }

    fn insert_check(&self, check_id: String, requester: String) {
        self.checks.write().unwrap().insert(check_id, requester);
    }

    fn remove_check(&self, check_id: &str) {
        self.checks.write().unwrap().remove(check_id);
    }

    fn remove(&self, run_id: &str) {
        self.runs.write().unwrap().remove(run_id);
    }
}

fn invalid(reason: &'static str) -> RpcError {
    err_reason(ErrorCode::Invalid, "mirror request rejected", reason)
}

fn invalid_field(field: &'static str) -> RpcError {
    let mut error = RpcError::new(ErrorCode::Invalid, "invalid mirror parameter");
    if let Some(data) = &mut error.data {
        data.field = Some(field.into());
    }
    error
}

fn internal(message: &'static str) -> RpcError {
    RpcError::new(ErrorCode::Internal, message)
}

fn storage_error(_: impl std::fmt::Display) -> RpcError {
    internal("mirror storage error")
}

fn canonical_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|uuid| uuid.hyphenated().to_string() == value)
}
