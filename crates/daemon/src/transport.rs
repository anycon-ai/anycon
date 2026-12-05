//! RPC 消息的加密前打包；大消息移到阻塞线程池，避免 DEFLATE 占用异步工作线程。

/// 64 KiB 以上的打包交给阻塞线程；等待结果后才加密，保持每个通道的发送顺序。
pub(crate) async fn pack_message(
    plaintext: Vec<u8>,
    compress_min: Option<usize>,
) -> Result<Vec<u8>, tokio::task::JoinError> {
    if plaintext.len() >= 64 * 1024 {
        tokio::task::spawn_blocking(move || anycon_crypto::pack(&plaintext, compress_min)).await
    } else {
        Ok(anycon_crypto::pack(&plaintext, compress_min))
    }
}
