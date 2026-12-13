//! HTTP-транспорт на reqwest (rustls, без редиректов, таймауты).

use std::sync::Arc;
use std::time::Duration;

use crate::error::TransportError;
use crate::transport::scheduler::RequestScheduler;

#[derive(Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
    scheduler: Arc<RequestScheduler>,
}

impl HttpTransport {
    pub fn new(scheduler: Arc<RequestScheduler>) -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(4)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("vk-ymusic-cdk/0.1")
            .build()
            .map_err(TransportError::from)?;

        Ok(Self { client, scheduler })
    }

    /// Выполняет GET через планировщик (rate limiter + retry обрабатываются
    /// выше, здесь — только отправка и декодирование состояния).
    pub async fn get(
        &self,
        url: &str,
        headers: &reqwest::header::HeaderMap,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<reqwest::Response, TransportError> {
        let _permit = self.scheduler.acquire(cancel).await?;

        let mut request = self.client.get(url);
        for (k, v) in headers {
            request = request.header(k, v);
        }

        let response = request.send().await.map_err(TransportError::from)?;
        if response.status().is_server_error() {
            return Err(TransportError::HttpStatus {
                status: response.status().as_u16(),
            });
        }
        Ok(response)
    }

    /// POST с JSON-телом.
    pub async fn post_json(
        &self,
        url: &str,
        headers: &reqwest::header::HeaderMap,
        body: serde_json::Value,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<reqwest::Response, TransportError> {
        let _permit = self.scheduler.acquire(cancel).await?;

        let mut request = self.client.post(url).json(&body);
        for (k, v) in headers {
            request = request.header(k, v);
        }

        let response = request.send().await.map_err(TransportError::from)?;
        if response.status().is_server_error() {
            return Err(TransportError::HttpStatus {
                status: response.status().as_u16(),
            });
        }
        Ok(response)
    }
}
