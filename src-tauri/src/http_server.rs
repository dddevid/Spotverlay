use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::settings::Settings;
use crate::AUTO_HIDE_MS;

const OVERLAY_HTML: &str = include_str!("../../src/overlay.html");
const OVERLAY_CSS: &str = include_str!("../../src/overlay.css");
const OVERLAY_JS: &str = include_str!("../../src/overlay.js");

const MAX_HEADER_LINES: usize = 64;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlayingPayload {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub playing: bool,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum OverlayEvent {
    NowPlaying(NowPlayingPayload),
    ShowCard,
    HideCard,
    SettingsUpdated(Settings),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpServerStatus {
    pub running: bool,
    pub port: u16,
    pub url: String,
    pub error: Option<String>,
}

pub struct HttpSharedState {
    pub settings: Arc<Mutex<Settings>>,
    pub last_payload: Arc<Mutex<Option<NowPlayingPayload>>>,
    pub card_visible: Arc<Mutex<bool>>,
    pub event_tx: broadcast::Sender<OverlayEvent>,
}

pub struct HttpServerManager {
    running_port: Option<u16>,
    shutdown_tx: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
    last_error: Option<String>,
}

impl HttpServerManager {
    pub fn new() -> Self {
        Self {
            running_port: None,
            shutdown_tx: None,
            task: None,
            last_error: None,
        }
    }

    pub fn status(&self, configured_port: u16) -> HttpServerStatus {
        let is_alive = self
            .task
            .as_ref()
            .map(|handle| !handle.is_finished())
            .unwrap_or(false);
        let port = if is_alive {
            self.running_port.unwrap_or(configured_port)
        } else {
            configured_port
        };
        HttpServerStatus {
            running: is_alive,
            port,
            url: format!("http://127.0.0.1:{}", port),
            error: if is_alive {
                None
            } else {
                self.last_error.clone()
            },
        }
    }

    pub async fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
        self.running_port = None;
    }

    pub async fn reconcile(
        &mut self,
        enabled: bool,
        port: u16,
        shared: Arc<HttpSharedState>,
    ) -> HttpServerStatus {
        if !enabled {
            self.stop().await;
            self.last_error = None;
            return self.status(port);
        }

        let already_running_same_port = self.running_port == Some(port)
            && self
                .task
                .as_ref()
                .map(|handle| !handle.is_finished())
                .unwrap_or(false);
        if already_running_same_port {
            self.last_error = None;
            return self.status(port);
        }

        self.stop().await;

        let addr = format!("127.0.0.1:{}", port);
        match TcpListener::bind(&addr).await {
            Ok(listener) => {
                let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
                let task = tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            accept_res = listener.accept() => {
                                match accept_res {
                                    Ok((stream, _peer)) => {
                                        let conn_shared = Arc::clone(&shared);
                                        let conn_shutdown = shutdown_rx.clone();
                                        tokio::spawn(async move {
                                            let _ = handle_connection(stream, conn_shared, conn_shutdown).await;
                                        });
                                    }
                                    Err(_) => {
                                        tokio::time::sleep(Duration::from_millis(50)).await;
                                    }
                                }
                            }
                        }
                    }
                });

                self.running_port = Some(bound_port);
                self.shutdown_tx = Some(shutdown_tx);
                self.task = Some(task);
                self.last_error = None;
                self.status(bound_port)
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                self.status(port)
            }
        }
    }
}

async fn handle_connection(
    stream: TcpStream,
    shared: Arc<HttpSharedState>,
    shutdown_rx: watch::Receiver<bool>,
) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut buf_reader = BufReader::new(reader);

    let mut request_line = String::new();
    let read_res = tokio::time::timeout(READ_TIMEOUT, buf_reader.read_line(&mut request_line)).await;
    match read_res {
        Ok(Ok(0)) | Err(_) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Ok(Ok(_)) => {}
    }

    // Drain request headers
    let mut header_line = String::new();
    for _ in 0..MAX_HEADER_LINES {
        header_line.clear();
        match tokio::time::timeout(READ_TIMEOUT, buf_reader.read_line(&mut header_line)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Err(e)) => return Err(e),
            Ok(Ok(_)) => {
                if header_line == "\r\n" || header_line == "\n" {
                    break;
                }
            }
        }
    }

    let mut parts = request_line.trim().split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\n\
            Access-Control-Allow-Origin: *\r\n\
            Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
            Access-Control-Allow-Headers: Content-Type\r\n\
            Content-Length: 0\r\n\
            Connection: close\r\n\r\n";
        writer.write_all(resp.as_bytes()).await?;
        writer.flush().await?;
        return Ok(());
    }

    if method != "GET" && method != "HEAD" {
        return write_response(
            &mut writer,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed",
            false,
        )
        .await;
    }

    let is_head = method == "HEAD";

    match path {
        "/" | "/overlay" | "/overlay.html" => {
            write_response(
                &mut writer,
                "200 OK",
                "text/html; charset=utf-8",
                OVERLAY_HTML.as_bytes(),
                is_head,
            )
            .await
        }
        "/overlay.css" => {
            write_response(
                &mut writer,
                "200 OK",
                "text/css; charset=utf-8",
                OVERLAY_CSS.as_bytes(),
                is_head,
            )
            .await
        }
        "/overlay.js" => {
            write_response(
                &mut writer,
                "200 OK",
                "application/javascript; charset=utf-8",
                OVERLAY_JS.as_bytes(),
                is_head,
            )
            .await
        }
        "/api/now-playing" => {
            let body = {
                let payload = shared.last_payload.lock().unwrap().clone();
                let visible = *shared.card_visible.lock().unwrap();
                match payload {
                    Some(p) => serde_json::json!({
                        "title": p.title,
                        "artist": p.artist,
                        "album": p.album,
                        "playing": p.playing,
                        "thumbnailUrl": p.thumbnail_url,
                        "visible": visible,
                    }),
                    None => serde_json::json!({
                        "title": null,
                        "artist": null,
                        "album": null,
                        "playing": false,
                        "thumbnailUrl": null,
                        "visible": false,
                    }),
                }
                .to_string()
            };
            write_response(
                &mut writer,
                "200 OK",
                "application/json; charset=utf-8",
                body.as_bytes(),
                is_head,
            )
            .await
        }
        "/api/settings" => {
            let body = {
                let settings = shared.settings.lock().unwrap().clone();
                serde_json::to_string(&settings).unwrap_or_else(|_| "{}".to_string())
            };
            write_response(
                &mut writer,
                "200 OK",
                "application/json; charset=utf-8",
                body.as_bytes(),
                is_head,
            )
            .await
        }
        "/events" => {
            if is_head {
                let header = "HTTP/1.1 200 OK\r\n\
                    Content-Type: text/event-stream; charset=utf-8\r\n\
                    Cache-Control: no-cache\r\n\
                    Access-Control-Allow-Origin: *\r\n\
                    Connection: close\r\n\r\n";
                writer.write_all(header.as_bytes()).await?;
                writer.flush().await?;
                return Ok(());
            }
            handle_sse(&mut writer, shared, shutdown_rx).await
        }
        _ => {
            write_response(
                &mut writer,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
                is_head,
            )
            .await
        }
    }
}

async fn write_response(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    status: &str,
    content_type: &str,
    body: &[u8],
    is_head: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-cache, no-store, must-revalidate\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    writer.write_all(header.as_bytes()).await?;
    if !is_head {
        writer.write_all(body).await?;
    }
    writer.flush().await?;
    Ok(())
}

async fn write_sse_event(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    event_name: &str,
    data: &str,
) -> std::io::Result<()> {
    let frame = format!("event: {}\ndata: {}\n\n", event_name, data);
    writer.write_all(frame.as_bytes()).await?;
    writer.flush().await
}

async fn handle_sse(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    shared: Arc<HttpSharedState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> std::io::Result<()> {
    // Subscribe BEFORE reading snapshot so no events are lost in between
    let mut rx = shared.event_tx.subscribe();

    let header = "HTTP/1.1 200 OK\r\n\
        Content-Type: text/event-stream; charset=utf-8\r\n\
        Cache-Control: no-cache, no-store, must-revalidate\r\n\
        Connection: keep-alive\r\n\
        X-Accel-Buffering: no\r\n\
        Access-Control-Allow-Origin: *\r\n\r\n";
    writer.write_all(header.as_bytes()).await?;
    writer.flush().await?;

    // Send initial snapshot so newly connected OBS browser sources render immediately
    let (settings, payload, card_visible) = {
        let s = shared.settings.lock().unwrap().clone();
        let p = shared.last_payload.lock().unwrap().clone();
        let v = *shared.card_visible.lock().unwrap();
        (s, p, v)
    };

    if let Ok(settings_json) = serde_json::to_string(&settings) {
        write_sse_event(writer, "settings-updated", &settings_json).await?;
    }

    let mut initial_hide_deadline: Option<Instant> = None;
    if let Some(p) = payload {
        if let Ok(payload_json) = serde_json::to_string(&p) {
            write_sse_event(writer, "now-playing", &payload_json).await?;
        }
        // Show card on connect when music is active so OBS users immediately see it
        if card_visible || settings.always_on_top || p.playing {
            write_sse_event(writer, "show-card", "{}").await?;
            if !settings.always_on_top && !card_visible {
                initial_hide_deadline = Some(Instant::now() + Duration::from_millis(AUTO_HIDE_MS));
            }
        }
    }

    let mut keepalive = tokio::time::interval(SSE_KEEPALIVE);
    keepalive.tick().await; // consume immediate first tick

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = keepalive.tick() => {
                writer.write_all(b": keepalive\n\n").await?;
                writer.flush().await?;
            }
            _ = async {
                match initial_hide_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                initial_hide_deadline = None;
                let always_on_top = shared.settings.lock().unwrap().always_on_top;
                if !always_on_top {
                    write_sse_event(writer, "hide-card", "{}").await?;
                }
            }
            recv = rx.recv() => {
                match recv {
                    Ok(OverlayEvent::NowPlaying(p)) => {
                        if let Ok(json) = serde_json::to_string(&p) {
                            write_sse_event(writer, "now-playing", &json).await?;
                        }
                    }
                    Ok(OverlayEvent::ShowCard) => {
                        initial_hide_deadline = None;
                        write_sse_event(writer, "show-card", "{}").await?;
                    }
                    Ok(OverlayEvent::HideCard) => {
                        initial_hide_deadline = None;
                        write_sse_event(writer, "hide-card", "{}").await?;
                    }
                    Ok(OverlayEvent::SettingsUpdated(s)) => {
                        if s.always_on_top {
                            initial_hide_deadline = None;
                        }
                        if let Ok(json) = serde_json::to_string(&s) {
                            write_sse_event(writer, "settings-updated", &json).await?;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (s, p) = {
                            let s = shared.settings.lock().unwrap().clone();
                            let p = shared.last_payload.lock().unwrap().clone();
                            (s, p)
                        };
                        if let Ok(json) = serde_json::to_string(&s) {
                            write_sse_event(writer, "settings-updated", &json).await?;
                        }
                        if let Some(p) = p {
                            if let Ok(json) = serde_json::to_string(&p) {
                                write_sse_event(writer, "now-playing", &json).await?;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn make_shared() -> Arc<HttpSharedState> {
        let (event_tx, _) = broadcast::channel(32);
        Arc::new(HttpSharedState {
            settings: Arc::new(Mutex::new(Settings::default())),
            last_payload: Arc::new(Mutex::new(Some(NowPlayingPayload {
                title: Some("Midnight City".to_string()),
                artist: Some("M83".to_string()),
                album: Some("Hurry Up, We're Dreaming".to_string()),
                playing: true,
                thumbnail_url: Some("https://example.com/art.jpg".to_string()),
            }))),
            card_visible: Arc::new(Mutex::new(true)),
            event_tx,
        })
    }

    async fn send_http(port: u16, req: &str) -> String {
        let mut stream = TcpStream::connect(format!("127.0.0.1:{}", port))
            .await
            .unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).to_string()
    }

    #[tokio::test]
    async fn serves_static_assets_and_api_and_shuts_down() {
        let shared = make_shared();
        let mut mgr = HttpServerManager::new();
        let status = mgr.reconcile(true, 0, Arc::clone(&shared)).await;
        assert!(status.running);
        assert!(status.port > 0);
        assert!(status.error.is_none());

        let html = send_http(
            status.port,
            "GET /?position=bottom-left HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(html.starts_with("HTTP/1.1 200 OK"));
        assert!(html.contains("text/html"));
        assert!(html.contains("Spotverlay"));

        let css = send_http(status.port, "GET /overlay.css HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        assert!(css.starts_with("HTTP/1.1 200 OK"));
        assert!(css.contains("text/css"));

        let js = send_http(status.port, "GET /overlay.js HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        assert!(js.starts_with("HTTP/1.1 200 OK"));
        assert!(js.contains("application/javascript"));

        let api = send_http(
            status.port,
            "GET /api/now-playing HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(api.starts_with("HTTP/1.1 200 OK"));
        assert!(api.contains("Midnight City"));
        assert!(api.contains("M83"));

        let not_found = send_http(status.port, "GET /nope HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        assert!(not_found.starts_with("HTTP/1.1 404 Not Found"));

        let stopped = mgr.reconcile(false, status.port, Arc::clone(&shared)).await;
        assert!(!stopped.running);
        assert!(TcpStream::connect(format!("127.0.0.1:{}", status.port)).await.is_err());
    }

    #[tokio::test]
    async fn streams_sse_snapshot_and_live_events() {
        let shared = make_shared();
        let mut mgr = HttpServerManager::new();
        let status = mgr.reconcile(true, 0, Arc::clone(&shared)).await;
        assert!(status.running);

        let mut stream = TcpStream::connect(format!("127.0.0.1:{}", status.port))
            .await
            .unwrap();
        stream
            .write_all(b"GET /events HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();

        let mut reader = BufReader::new(stream);
        let mut received = String::new();
        for _ in 0..20 {
            let mut line = String::new();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            if n == 0 {
                break;
            }
            received.push_str(&line);
            if received.contains("event: show-card") {
                break;
            }
        }
        assert!(received.contains("text/event-stream"));
        assert!(received.contains("event: settings-updated"));
        assert!(received.contains("event: now-playing"));
        assert!(received.contains("Midnight City"));
        assert!(received.contains("event: show-card"));

        // Push a live event and verify delivery
        let _ = shared.event_tx.send(OverlayEvent::HideCard);
        let mut live = String::new();
        for _ in 0..5 {
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            live.push_str(&line);
            if live.contains("event: hide-card") {
                break;
            }
        }
        assert!(live.contains("event: hide-card"));

        mgr.stop().await;
    }
}
