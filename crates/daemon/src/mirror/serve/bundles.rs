//! 远程检查的 bundle 上传（§ 30.22）：镜像设备经 blob 方法传来的 git bundle。
//!
//! 不进 `blobs` 表：文件放在单独的目录里，只在内存里登记属于哪台设备、多大、什么时候传完；daemon 启动时清空这个目录。
//! 所以它不能被会话消息引用，`blob.get` 读不到，别的设备的调用也碰不到。内容不进日志、不进审计。

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{
    AttachmentRef, BlobIdParams, BlobPutBeginParams, BlobPutBeginResult, BlobPutChunkParams, ErrorCode, RpcError,
};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use rand::Rng;
use tokio::sync::{OwnedRwLockReadGuard, RwLock as AsyncRwLock};

use crate::blobs::{
    declared_mime, is_blob_id, is_sha256_hex, validate_name, verify, CHUNK_SIZE, OCTET_STREAM, REASON_DISK_FULL,
    REASON_FINALIZING, REASON_HASH_MISMATCH, REASON_INCOMPLETE, REASON_TOO_LARGE,
};
use crate::config::Paths;
use crate::sys::{write_all_at, OwnerOnly};
use crate::util::now_ms;
use crate::worktree::err_reason;

/// 一个 bundle 的大小上限（不受 `sessions.max_attachment_bytes` 限制）。
pub const BUNDLE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 每台设备同时至多几个（上传中的和传完还没用掉的合计）。
const BUNDLES_PER_DEVICE: usize = 2;
/// 上传中多久没有新块、传完后多久没被用掉就回收。
const BUNDLE_TTL: Duration = Duration::from_secs(10 * 60);

type RpcResult<T> = Result<T, RpcError>;

struct Bundle {
    device: String,
    name: String,
    mime: String,
    size: u64,
    sha256: String,
    received: Vec<bool>,
    /// 传完并且校验过。
    done: bool,
    /// 上传中：最后一块的时间；传完：传完的时间。
    touched_ms: u64,
    file: Arc<File>,
    /// 块拿读锁，收尾拿写锁：收尾开始校验时已经在写的块都写完了。
    gate: Arc<AsyncRwLock<()>>,
}

impl Bundle {
    fn reference(&self, id: &str) -> AttachmentRef {
        AttachmentRef {
            blob_id: id.into(),
            name: self.name.clone(),
            mime: self.mime.clone(),
            bytes: self.size,
            width: None,
            height: None,
        }
    }
}

/// 交给导入用的 bundle：已经从登记里拿走，丢弃时删文件。
pub(crate) struct TakenBundle {
    pub(crate) path: PathBuf,
}

impl Drop for TakenBundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 内存里登记的 bundle 和它们所在的目录。
pub struct Bundles {
    dir: PathBuf,
    list: Mutex<HashMap<String, Bundle>>,
    /// 测试里往前拨的时钟偏移（毫秒）。
    clock_offset_ms: AtomicU64,
}

impl Bundles {
    /// 建目录（0700）并清空：上次留下的 bundle 一律作废。
    pub fn open(paths: &Paths) -> std::io::Result<Bundles> {
        // 这个路径会交给 git（工作目录是项目），要绝对路径
        let dir = std::path::absolute(paths.home.join("mirror-bundles"))?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        crate::sys::restrict_to_owner(&dir)?;
        Ok(Bundles { dir, list: Mutex::new(HashMap::new()), clock_offset_ms: AtomicU64::new(0) })
    }

    fn now(&self) -> u64 {
        now_ms() + self.clock_offset_ms.load(Ordering::Relaxed)
    }

    /// 测试用：把回收的时钟往前拨。
    pub fn advance_clock(&self, d: Duration) {
        self.clock_offset_ms.fetch_add(d.as_millis() as u64, Ordering::Relaxed);
    }

    /// 放 bundle 文件的目录。
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.bundle"))
    }

    /// 回收超时的（上传中没有新块，或传完没被用掉）。
    pub(crate) fn expire(&self) {
        let now = self.now();
        let ttl = BUNDLE_TTL.as_millis() as u64;
        self.list.lock().unwrap().retain(|id, bundle| {
            let keep = now.saturating_sub(bundle.touched_ms) < ttl;
            if !keep {
                let _ = std::fs::remove_file(self.path(id));
            }
            keep
        });
    }

    /// 这个 id 是不是一个 bundle（不论属于谁）。
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.list.lock().unwrap().contains_key(id)
    }

    pub(crate) async fn put_begin(
        &self,
        device: &str,
        p: BlobPutBeginParams,
        disk_reserve: u64,
    ) -> RpcResult<BlobPutBeginResult> {
        self.expire();
        validate_name(&p.name)?;
        if p.size == 0 || p.size > BUNDLE_MAX_BYTES {
            return Err(err_reason(
                ErrorCode::Invalid,
                format!("size must be between 1 and {BUNDLE_MAX_BYTES} bytes"),
                REASON_TOO_LARGE,
            ));
        }
        if !is_sha256_hex(&p.sha256) {
            return Err(RpcError::new(ErrorCode::Invalid, "sha256 must be 64 lowercase hex characters"));
        }
        if crate::doctor::disk_free(&self.dir) < p.size.saturating_add(disk_reserve) {
            return Err(err_reason(
                ErrorCode::Busy,
                "the node is low on disk space; try again later",
                REASON_DISK_FULL,
            ));
        }
        let id = format!("{:032x}", rand::thread_rng().gen::<u128>());
        let chunk_count = u32::try_from(p.size.div_ceil(u64::from(CHUNK_SIZE))).unwrap_or(u32::MAX);
        let now = self.now();
        // 建稀疏文件很快；和数个数放在同一把锁里，并发的两个开始不会一起越过上限
        let mut list = self.list.lock().unwrap();
        if list.values().filter(|b| b.device == device).count() >= BUNDLES_PER_DEVICE {
            return Err(RpcError::new(
                ErrorCode::Busy,
                format!("at most {BUNDLES_PER_DEVICE} bundles can be waiting at the same time"),
            ));
        }
        let path = self.path(&id);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .owner_only()
            .open(&path)
            .and_then(|f| f.set_len(p.size).map(|()| f))
            .map_err(|e| {
                let _ = std::fs::remove_file(&path);
                io_error(e)
            })?;
        list.insert(
            id.clone(),
            Bundle {
                device: device.into(),
                name: p.name,
                mime: declared_mime(&p.mime),
                size: p.size,
                sha256: p.sha256,
                received: vec![false; chunk_count as usize],
                done: false,
                touched_ms: now,
                file: Arc::new(file),
                gate: Arc::new(AsyncRwLock::new(())),
            },
        );
        Ok(BlobPutBeginResult {
            blob_id: id,
            chunk_size: CHUNK_SIZE,
            expires_at_ms: now + BUNDLE_TTL.as_millis() as u64,
        })
    }

    /// 这台设备的这个上传里第 `index` 块该有多长，连同文件和读写锁。
    fn chunk_plan(&self, device: &str, id: &str, index: u32) -> RpcResult<(Arc<File>, u64, Arc<AsyncRwLock<()>>)> {
        let list = self.list.lock().unwrap();
        let bundle = list.get(id).filter(|b| b.device == device).ok_or_else(|| not_found(id))?;
        if bundle.done {
            return Err(err_reason(ErrorCode::Invalid, "the upload is already finished", REASON_FINALIZING));
        }
        if index as usize >= bundle.received.len() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("index {index} is out of range")));
        }
        let expected = (bundle.size - u64::from(index) * u64::from(CHUNK_SIZE)).min(u64::from(CHUNK_SIZE));
        Ok((bundle.file.clone(), expected, bundle.gate.clone()))
    }

    pub(crate) async fn put_chunk(&self, device: &str, p: BlobPutChunkParams) -> RpcResult<()> {
        if !is_blob_id(&p.blob_id) {
            return Err(invalid_id());
        }
        self.expire();
        let (_, expected, gate) = self.chunk_plan(device, &p.blob_id, p.index)?;
        if (p.data.len() as u64) > expected.div_ceil(3) * 4 {
            return Err(RpcError::new(ErrorCode::Invalid, "the chunk is longer than expected"));
        }
        let guard = gate.read_owned().await;
        let (file, expected, _) = self.chunk_plan(device, &p.blob_id, p.index)?;
        let offset = u64::from(p.index) * u64::from(CHUNK_SIZE);
        let data = p.data;
        let guard = tokio::task::spawn_blocking(move || -> RpcResult<OwnedRwLockReadGuard<()>> {
            let bytes = B64
                .decode(data.as_bytes())
                .map_err(|_| RpcError::new(ErrorCode::Invalid, "data is not valid base64"))?;
            if bytes.len() as u64 != expected {
                return Err(RpcError::new(
                    ErrorCode::Invalid,
                    format!("the chunk must be exactly {expected} bytes, got {}", bytes.len()),
                ));
            }
            write_all_at(&file, &bytes, offset).map_err(io_error)?;
            Ok(guard)
        })
        .await
        .map_err(io_error)??;
        let now = self.now();
        if let Some(bundle) = self.list.lock().unwrap().get_mut(&p.blob_id) {
            bundle.received[p.index as usize] = true;
            bundle.touched_ms = now;
        }
        drop(guard);
        Ok(())
    }

    /// 校验大小和 SHA-256。重复调用返回同一个结果；并发的第二个在写锁上等第一个。
    pub(crate) async fn put_end(&self, device: &str, p: BlobIdParams) -> RpcResult<AttachmentRef> {
        if !is_blob_id(&p.blob_id) {
            return Err(invalid_id());
        }
        self.expire();
        let id = p.blob_id;
        let gate = self
            .list
            .lock()
            .unwrap()
            .get(&id)
            .filter(|b| b.device == device)
            .map(|b| b.gate.clone())
            .ok_or_else(|| not_found(&id))?;
        let _writes_done = gate.write_owned().await;
        let (file, size, sha256) = {
            let list = self.list.lock().unwrap();
            let bundle = list.get(&id).ok_or_else(|| not_found(&id))?;
            if bundle.done {
                return Ok(bundle.reference(&id));
            }
            let missing = bundle.received.iter().filter(|r| !**r).count();
            if missing > 0 {
                return Err(err_reason(
                    ErrorCode::Invalid,
                    format!("{missing} chunk(s) have not been received"),
                    REASON_INCOMPLETE,
                ));
            }
            (bundle.file.clone(), bundle.size, bundle.sha256.clone())
        };
        let matches = tokio::task::spawn_blocking(move || verify(&file, size, OCTET_STREAM, &sha256).is_ok())
            .await
            .map_err(io_error)?;
        let now = self.now();
        let mut list = self.list.lock().unwrap();
        if !matches {
            list.remove(&id);
            let _ = std::fs::remove_file(self.path(&id));
            return Err(err_reason(ErrorCode::Invalid, "the upload does not match its sha256", REASON_HASH_MISMATCH));
        }
        let bundle = list.get_mut(&id).ok_or_else(|| not_found(&id))?;
        bundle.done = true;
        bundle.touched_ms = now;
        Ok(bundle.reference(&id))
    }

    /// 丢掉自己的 bundle；别的设备的 → `not_found`；本来就没有 → 成功。
    pub(crate) fn discard(&self, device: &str, id: &str) -> RpcResult<()> {
        if !is_blob_id(id) {
            return Err(invalid_id());
        }
        let mut list = self.list.lock().unwrap();
        match list.get(id) {
            Some(bundle) if bundle.device != device => Err(not_found(id)),
            Some(_) => {
                list.remove(id);
                let _ = std::fs::remove_file(self.path(id));
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// 取走这台设备传完的 bundle；别人的、没传完的、回收了的都没有。
    pub(crate) fn take(&self, device: &str, id: &str) -> Option<TakenBundle> {
        self.expire();
        let mut list = self.list.lock().unwrap();
        if !list.get(id).is_some_and(|b| b.device == device && b.done) {
            return None;
        }
        list.remove(id);
        Some(TakenBundle { path: self.path(id) })
    }

    /// 设备被吊销：它的 bundle 一起删掉。
    pub(crate) fn remove_device(&self, device: &str) {
        self.list.lock().unwrap().retain(|id, bundle| {
            let keep = bundle.device != device;
            if !keep {
                let _ = std::fs::remove_file(self.path(id));
            }
            keep
        });
    }
}

fn invalid_id() -> RpcError {
    RpcError::new(ErrorCode::Invalid, "blob_id must be 32 lowercase hex characters")
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("upload {id} does not exist (finished, discarded or expired)"))
}

fn io_error(error: impl std::fmt::Display) -> RpcError {
    tracing::warn!(error = %error, "cannot store a check bundle");
    RpcError::new(ErrorCode::Internal, "cannot store the bundle")
}
