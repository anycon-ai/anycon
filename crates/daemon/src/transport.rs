//! RPC 消息的加密前打包；大消息移到阻塞线程池，避免 DEFLATE 占用异步工作线程。

/// 需要尝试压缩且至少 64 KiB 时交给阻塞线程；等待结果后才加密，保持每个通道的发送顺序。
pub(crate) async fn pack_message(
    plaintext: Vec<u8>,
    compress_min: Option<usize>,
) -> Result<Vec<u8>, tokio::task::JoinError> {
    if plaintext.len() >= 64 * 1024 && compress_min.is_some_and(|min| plaintext.len() >= min) {
        tokio::task::spawn_blocking(move || anycon_crypto::pack(&plaintext, compress_min)).await
    } else {
        Ok(anycon_crypto::pack(&plaintext, compress_min))
    }
}

#[cfg(test)]
mod tests {
    //! 不尝试压缩的打包只复制消息体，立即完成而不等待阻塞线程池。
    use super::*;

    #[tokio::test]
    async fn large_messages_without_compression_pack_inline() {
        let plaintext = vec![42; 64 * 1024];
        for compress_min in [None, Some(plaintext.len() + 1)] {
            let mut packing = Box::pin(pack_message(plaintext.clone(), compress_min));
            let packed = std::future::poll_fn(|cx| match std::future::Future::poll(packing.as_mut(), cx) {
                std::task::Poll::Ready(result) => std::task::Poll::Ready(result.unwrap()),
                std::task::Poll::Pending => panic!("uncompressed packing must finish inline"),
            })
            .await;
            assert_eq!(packed[0], 0);
            assert_eq!(&packed[1..], plaintext);
        }
    }
}
