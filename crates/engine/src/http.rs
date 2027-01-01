//! 读取 HTTP 响应的公用部分。

pub(crate) enum BodyError {
    Network(reqwest::Error),
    TooLarge,
}

/// 读取完整的响应正文，超过 `limit` 字节时报错。`progress` 在每次收到数据后得到累计字节数。
///
/// 连接提前断开时返回错误，不会得到不完整的内容。
pub(crate) async fn read_body(
    mut response: reqwest::Response,
    limit: usize,
    mut progress: impl FnMut(u64),
) -> Result<Vec<u8>, BodyError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(BodyError::Network)? {
        if body.len() + chunk.len() > limit {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
        progress(body.len() as u64);
    }
    Ok(body)
}
