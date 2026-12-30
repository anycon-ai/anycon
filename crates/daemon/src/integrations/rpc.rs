//! 集成客户端请求和仅本机的授权管理。

use anycon_protocol::{methods, *};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::rpc::local_methods as local;

type RpcResult = std::result::Result<Value, RpcError>;

pub(crate) async fn dispatch(c: &Ctx, caller: &Caller, method: &str, p: Value) -> RpcResult {
    if caller.is_mcp()
        || caller.is_twin_device()
        || caller.is_mirror_device()
        || method.starts_with("local.") && !caller.local
    {
        return Err(RpcError::new(ErrorCode::Forbidden, "integration requires an authorized client"));
    }
    let i = &c.integrations;
    match method {
        methods::INTEGRATION_STATUS => ok(i.status(caller.local).await?),
        methods::INTEGRATION_INBOX => ok(i.inbox(params(p)?).await?),
        methods::INTEGRATION_ACCEPT => ok(super::inbox::accept(c, caller, params(p)?).await?),
        methods::INTEGRATION_IGNORE => {
            let IntegrationIdParams { id } = params(p)?;
            i.ignore(&id).await?;
            audit(c, caller, method, &id).await;
            ok(Empty {})
        }
        methods::INTEGRATION_REPLY => {
            let delivery = i.reply(params(p)?).await?;
            audit(c, caller, method, &delivery.id).await;
            ok(delivery)
        }
        methods::INTEGRATION_PAUSE => {
            let IntegrationIdParams { id } = params(p)?;
            let mut connection = i.set_enabled(&id, false).await?;
            if !caller.local {
                connection.callback_path = None;
            }
            audit(c, caller, method, &id).await;
            ok(connection)
        }
        local::INTEGRATION_INSTALL => {
            let manifest = i.install(params(p)?).await?;
            audit(c, caller, method, &manifest.id).await;
            ok(manifest)
        }
        local::INTEGRATION_UNINSTALL => {
            let IntegrationIdParams { id } = params(p)?;
            i.uninstall(&id).await?;
            audit(c, caller, method, &id).await;
            ok(Empty {})
        }
        local::INTEGRATION_CONNECTION_PUT => {
            let conn = i.put_connection(params(p)?).await?;
            audit(c, caller, method, &conn.id).await;
            ok(conn)
        }
        local::INTEGRATION_CONNECTION_SET_ENABLED => {
            let IntegrationSetEnabledParams { id, enabled } = params(p)?;
            let conn = i.set_enabled(&id, enabled).await?;
            audit(c, caller, method, &id).await;
            ok(conn)
        }
        local::INTEGRATION_CONNECTION_REVOKE => {
            let IntegrationIdParams { id } = params(p)?;
            i.revoke(&id).await?;
            audit(c, caller, method, &id).await;
            ok(Empty {})
        }
        local::INTEGRATION_RULE_PUT => {
            let rule = i.put_rule(params(p)?).await?;
            audit(c, caller, method, &rule.id).await;
            ok(rule)
        }
        local::INTEGRATION_RULE_DELETE => {
            let IntegrationIdParams { id } = params(p)?;
            i.delete_rule(&id).await?;
            audit(c, caller, method, &id).await;
            ok(Empty {})
        }
        local::INTEGRATION_SEND => {
            let delivery = i.send(params(p)?).await?;
            audit(c, caller, method, &delivery.id).await;
            ok(delivery)
        }
        local::INTEGRATION_HOSTED_PREVIEW => {
            let IntegrationIdParams { id } = params(p)?;
            ok(i.hosted_preview(&id).await?)
        }
        local::INTEGRATION_HOSTED_ENABLE => {
            let conn = i.hosted_enable(params(p)?).await?;
            audit(c, caller, method, &conn.id).await;
            ok(conn)
        }
        local::INTEGRATION_HOSTED_DISABLE => {
            let IntegrationHostedDisableParams { id, purge } = params(p)?;
            let conn = i.hosted_disable(&id, purge).await?;
            audit(c, caller, method, &id).await;
            ok(conn)
        }
        local::INTEGRATION_FORGET_ENDPOINT => {
            let IntegrationIdParams { id } = params(p)?;
            let conn = i.forget_endpoint(&id).await?;
            audit(c, caller, method, &id).await;
            ok(conn)
        }
        local::INTEGRATION_PASSTHROUGH_PREVIEW => {
            let IntegrationIdParams { id } = params(p)?;
            ok(i.passthrough_preview(&id).await?)
        }
        local::INTEGRATION_PASSTHROUGH_ENABLE => {
            let conn = i.passthrough_enable(params(p)?).await?;
            audit(c, caller, method, &conn.id).await;
            ok(conn)
        }
        local::INTEGRATION_PASSTHROUGH_DISABLE => {
            let IntegrationIdParams { id } = params(p)?;
            let conn = i.passthrough_disable(&id).await?;
            audit(c, caller, method, &id).await;
            ok(conn)
        }
        _ => {
            let mut err = RpcError::new(ErrorCode::Unsupported, "unknown integration method");
            err.code = -32601;
            Err(err)
        }
    }
}

fn params<T: DeserializeOwned>(v: Value) -> std::result::Result<T, RpcError> {
    let value = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(value).map_err(|_| RpcError::new(ErrorCode::Invalid, "invalid integration parameters"))
}

fn ok<T: Serialize>(value: T) -> RpcResult {
    serde_json::to_value(value)
        .map_err(|_| RpcError::new(ErrorCode::Internal, "could not serialize integration response"))
}

async fn audit(c: &Ctx, caller: &Caller, method: &str, id: &str) {
    c.audit.record(caller, method, Some(id), json!({})).await;
}
