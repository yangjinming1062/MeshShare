use anyhow::{ensure, Result};

pub(crate) async fn bounded_body(
    mut response: reqwest::Response,
    limit: usize,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let total = response.content_length();
    ensure!(
        total.is_none_or(|n| n <= limit as u64),
        "响应内容超过大小限制"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(chunk.len() <= limit - bytes.len(), "响应内容超过大小限制");
        bytes.extend_from_slice(&chunk);
        progress(bytes.len() as u64, total);
    }
    ensure!(
        total.is_none_or(|n| n == bytes.len() as u64),
        "响应长度不匹配"
    );
    Ok(bytes)
}
