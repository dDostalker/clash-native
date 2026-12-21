//! The running core's controller, reached over its IPC endpoint: a named pipe
//! on Windows, a Unix socket elsewhere. The core serves plain HTTP/1.1 and
//! WebSockets there; no TCP port is involved.

#[cfg(windows)]
use std::time::Duration;

use bytes::Bytes;
use core_model::{CoreError, Result};
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

#[cfg(windows)]
type Io = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type Io = tokio::net::UnixStream;

#[cfg(windows)]
/// How long to keep asking a pipe that has no instance free right now.
const PATIENCE: Duration = Duration::from_secs(3);
#[cfg(windows)]
const RETRY_EVERY: Duration = Duration::from_millis(10);

async fn connect(endpoint: &str) -> std::io::Result<Io> {
    #[cfg(windows)]
    {
        // The core creates a pipe's next instance after taking a connection:
        // a client asking in between finds none free, and is meant to ask
        // again. `ERROR_FILE_NOT_FOUND` and `ERROR_PIPE_BUSY`.
        fn brief(error: &std::io::Error) -> bool {
            matches!(error.raw_os_error(), Some(2 | 231))
        }
        let started = std::time::Instant::now();
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                Err(error) if brief(&error) && started.elapsed() < PATIENCE => {
                    tokio::time::sleep(RETRY_EVERY).await;
                }
                result => return result,
            }
        }
    }
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(endpoint).await
    }
}

#[derive(Clone, Debug)]
pub struct Controller {
    endpoint: String,
}

impl Controller {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Sends one request on a connection of its own and reads the whole
    /// response.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<Response<Bytes>> {
        let io = connect(&self.endpoint)
            .await
            .map_err(|error| CoreError::Unreachable(error.to_string()))?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(io))
            .await
            .map_err(|error| CoreError::Unreachable(error.to_string()))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });

        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "clash-native");
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(CoreError::other)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|error| CoreError::Unreachable(error.to_string()))?;

        let (parts, body) = response.into_parts();
        let body = body.collect().await.map_err(CoreError::other)?.to_bytes();
        Ok(Response::from_parts(parts, body))
    }

    /// `GET path`, with the response parsed as JSON.
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let response = self.request(Method::GET, path, None).await?;
        if response.status() != StatusCode::OK {
            return Err(rejected(response));
        }
        serde_json::from_slice(response.body()).map_err(CoreError::other)
    }

    /// Sends `body` and fails unless the core answers with `ok`.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
        ok: StatusCode,
    ) -> Result<()> {
        let response = self.request(method, path, body).await?;
        if response.status() == ok {
            return Ok(());
        }
        Err(rejected(response))
    }

    /// Opens the WebSocket stream at `path`.
    pub async fn stream(&self, path: &str) -> Result<Messages> {
        let io = connect(&self.endpoint)
            .await
            .map_err(|error| CoreError::Unreachable(error.to_string()))?;
        // tungstenite only takes `ws://` URIs and wants the handshake headers
        // in the request. The address is a placeholder: the bytes go to
        // `endpoint`, and the key is fixed as the endpoint is not public.
        let request = Request::builder()
            .uri(format!("ws://127.0.0.1{path}"))
            .header(header::HOST, "127.0.0.1")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Sec-WebSocket-Version", "13")
            .body(())
            .map_err(CoreError::other)?;
        let (stream, _) = tokio_tungstenite::client_async(request, io)
            .await
            .map_err(|error| CoreError::Unreachable(error.to_string()))?;
        Ok(Messages(stream))
    }
}

fn rejected(response: Response<Bytes>) -> CoreError {
    let status = response.status();
    let body = response.into_body();
    let message = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| String::from_utf8(body.to_vec()).ok())
        .unwrap_or_default();
    CoreError::Rejected(format!("{status}: {}", message.trim()))
}

/// The messages of one controller stream, as JSON.
pub struct Messages(WebSocketStream<Io>);

impl Messages {
    /// The next message as JSON; `None` once the stream ended.
    pub async fn next(&mut self) -> Option<serde_json::Value> {
        use futures::StreamExt;

        loop {
            match self.0.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(value) = serde_json::from_str(text.as_str()) {
                        return Some(value);
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
                _ => {}
            }
        }
    }
}

#[derive(serde::Deserialize)]
pub struct Version {
    pub version: String,
}
