use anyhow::{ensure, Context, Result};
use std::time::Duration;

pub(crate) async fn bounded_body(
    response: reqwest::Response,
    limit: usize,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    bounded_body_with_idle_timeout(response, limit, None, progress).await
}

pub(crate) async fn bounded_body_with_idle_timeout(
    mut response: reqwest::Response,
    limit: usize,
    idle_timeout: Option<Duration>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let total = response.content_length();
    ensure!(
        total.is_none_or(|n| n <= limit as u64),
        "响应内容超过大小限制"
    );
    let mut bytes = Vec::new();
    loop {
        let next = response.chunk();
        let chunk = match idle_timeout {
            Some(idle_timeout) => tokio::time::timeout(idle_timeout, next)
                .await
                .context("接收响应长时间没有数据")?,
            None => next.await,
        }
        .map_err(reqwest::Error::without_url)?;
        let Some(chunk) = chunk else { break };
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get, Router};
    use futures_util::{stream, StreamExt};
    use std::convert::Infallible;
    use tokio::{net::TcpListener, time};
    use tokio_util::bytes::Bytes;

    #[tokio::test]
    async fn bounded_body_times_out_only_when_no_chunk_arrives() {
        let app = Router::new()
            .route(
                "/progress",
                get(|| async {
                    let frames = stream::iter(0..4).then(|index| async move {
                        if index != 0 {
                            time::sleep(Duration::from_millis(400)).await;
                        }
                        Ok::<_, Infallible>(Bytes::from_static(b"1"))
                    });
                    Body::from_stream(frames)
                }),
            )
            .route(
                "/stalled",
                get(|| async {
                    Body::from_stream(
                        stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"1"))])
                            .chain(stream::pending()),
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = crate::runtime::node_http_client()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let progressing = client
            .get(format!("http://{address}/progress"))
            .send()
            .await
            .unwrap();
        let body =
            bounded_body_with_idle_timeout(progressing, 4, Some(Duration::from_secs(1)), |_, _| {})
                .await
                .unwrap();
        assert_eq!(body.as_slice(), b"1111");

        let stalled = client
            .get(format!("http://{address}/stalled"))
            .send()
            .await
            .unwrap();
        let error =
            bounded_body_with_idle_timeout(stalled, 4, Some(Duration::from_millis(50)), |_, _| {})
                .await
                .unwrap_err();
        assert!(error.is::<time::error::Elapsed>());
        server.abort();
    }
}
