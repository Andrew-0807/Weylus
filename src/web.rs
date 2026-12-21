use bytes::Bytes;
use fastwebsockets::upgrade;
use handlebars::Handlebars;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{HeaderMap, HOST, ORIGIN};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, warn};

use crate::websocket::{weylus_websocket_channel, WeylusClientConfig, WeylusClientHandler};

#[derive(Debug)]
pub enum WebStartUpMessage {
    Start,
    Error(String),
}

pub enum Web2UiMessage {
    UInputInaccessible,
    /// A connected tablet saved new settings to this serial's profile.
    ProfileSaved(String),
}

pub const INDEX_HTML: &str = std::include_str!("../www/templates/index.html");
pub const ACCESS_HTML: &str = std::include_str!("../www/static/access_code.html");
pub const STYLE_CSS: &str = std::include_str!("../www/static/style.css");
pub const LIB_JS: &str = std::include_str!("../www/static/lib.js");
pub const MARK_PNG: &[u8] = std::include_bytes!("../www/static/weylus-mark.png");
pub const FONT_GEIST_REGULAR: &[u8] =
    std::include_bytes!("../www/static/fonts/Geist-Regular.woff2");
pub const FONT_GEIST_MEDIUM: &[u8] = std::include_bytes!("../www/static/fonts/Geist-Medium.woff2");
pub const FONT_GEIST_SEMIBOLD: &[u8] =
    std::include_bytes!("../www/static/fonts/Geist-SemiBold.woff2");
pub const FONT_GEISTMONO_REGULAR: &[u8] =
    std::include_bytes!("../www/static/fonts/GeistMono-Regular.woff2");
pub const FONT_GEISTMONO_MEDIUM: &[u8] =
    std::include_bytes!("../www/static/fonts/GeistMono-Medium.woff2");

#[derive(Serialize)]
struct IndexTemplateContext {
    access_code: Option<String>,
    uinput_enabled: bool,
    capture_cursor_enabled: bool,
    log_level: String,
    enable_custom_input_areas: bool,
}

fn response_from_str(s: &str, content_type: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", content_type)
        // index/access/style/lib are edited during design work; never let a
        // browser serve a stale copy. Fonts/mark (response_from_bytes) stay
        // immutable since they don't change.
        .header("cache-control", "no-cache")
        .body(s.to_string().into())
        .unwrap()
}

fn response_from_bytes(b: &'static [u8], content_type: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", content_type)
        .header("cache-control", "public, max-age=31536000, immutable")
        .body(Bytes::from_static(b).into())
        .unwrap()
}

fn response_not_found() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("content-type", "text/html; charset=utf-8")
        .body("Not found!".into())
        .unwrap()
}

async fn response_from_path_or_default(
    path: Option<&PathBuf>,
    default: &str,
    content_type: &str,
) -> Response<Full<Bytes>> {
    match path {
        Some(path) => match tokio::fs::read_to_string(path).await {
            Ok(s) => response_from_str(&s, content_type),
            Err(err) => {
                warn!("Failed to load file: {}", err);
                response_from_str(default, content_type)
            }
        },
        None => response_from_str(default, content_type),
    }
}

/// Whether the request's query carries the access code, or none is set.
fn is_authorized(access_code: Option<&str>, query: Option<&str>) -> bool {
    let Some(access_code) = access_code else {
        return true;
    };
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, value)| key == "access_code" && value == access_code)
}

/// Browsers let any website open a websocket to this server, so only pages it served itself may.
/// Native clients send no `Origin` and are allowed.
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let origin_host = origin.to_str().ok().and_then(|o| o.split_once("://"));
    let host = headers.get(HOST).and_then(|h| h.to_str().ok());
    matches!((origin_host, host), (Some((_, o)), Some(h)) if o.eq_ignore_ascii_case(h))
}

/// Counts one client while it lives. Shutdown waits for the count to reach zero, so it must also
/// go down when the client's thread panics.
struct ConnectedClient {
    num_clients: Arc<AtomicUsize>,
    notify_disconnect: Arc<tokio::sync::Notify>,
}

impl ConnectedClient {
    fn new(num_clients: Arc<AtomicUsize>, notify_disconnect: Arc<tokio::sync::Notify>) -> Self {
        num_clients.fetch_add(1, Ordering::Relaxed);
        Self {
            num_clients,
            notify_disconnect,
        }
    }
}

impl Drop for ConnectedClient {
    fn drop(&mut self) {
        self.num_clients.fetch_sub(1, Ordering::Relaxed);
        self.notify_disconnect.notify_waiters();
    }
}

async fn serve(
    addr: SocketAddr,
    mut req: Request<Incoming>,
    context: Arc<Context<'_>>,
    sender_ui: mpsc::Sender<Web2UiMessage>,
    num_clients: Arc<AtomicUsize>,
    semaphore_websocket_shutdown: Arc<tokio::sync::Semaphore>,
    notify_disconnect: Arc<tokio::sync::Notify>,
) -> Result<Response<BoxBody<Bytes, Infallible>>, hyper::Error> {
    debug!("Got request: {:?}", req);
    let authed = is_authorized(context.web_config.access_code.as_deref(), req.uri().query());
    if req.method() != Method::GET {
        return Ok(response_not_found().map(|r| r.boxed()));
    }
    match req.uri().path() {
        "/" => {
            if !authed {
                return Ok(response_from_path_or_default(
                    context.web_config.custom_access_html.as_ref(),
                    ACCESS_HTML,
                    "text/html; charset=utf-8",
                )
                .await
                .map(|r| r.boxed()));
            }
            let config = IndexTemplateContext {
                access_code: context.web_config.access_code.clone(),
                uinput_enabled: cfg!(target_os = "linux"),
                capture_cursor_enabled: true,
                log_level: crate::log::get_log_level().to_string(),
                enable_custom_input_areas: context.web_config.enable_custom_input_areas,
            };

            let html = if let Some(path) = context.web_config.custom_index_html.as_ref() {
                let mut reg = Handlebars::new();
                if let Err(err) = reg.register_template_file("index", path) {
                    warn!("Failed to register template from path: {}", err);
                    context.templates.render("index", &config)
                } else {
                    reg.render("index", &config)
                }
            } else {
                context.templates.render("index", &config)
            };

            match html {
                Ok(html) => {
                    Ok(response_from_str(&html, "text/html; charset=utf-8").map(|r| r.boxed()))
                }
                Err(err) => {
                    error!("Failed to render index template: {}", err);
                    Ok(response_not_found().map(|r| r.boxed()))
                }
            }
        }
        "/ws" => {
            if !origin_allowed(req.headers()) {
                warn!(address = ?addr, "Refused a websocket opened by another website.");
                return Ok(Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body("forbidden".to_string().boxed())
                    .unwrap());
            }
            if !authed {
                return Ok(Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body("unauthorized".to_string().boxed())
                    .unwrap());
            }

            let (response, fut) = upgrade::upgrade(&mut req).unwrap();
            let connected = ConnectedClient::new(num_clients, notify_disconnect);

            let mut config = context.weylus_client_config.clone();
            config.local_peer = addr.ip().to_canonical().is_loopback();
            let sender_profile = sender_ui.clone();
            tokio::spawn(async move {
                match fut.await {
                    Ok(ws) => {
                        let (sender, receiver) =
                            weylus_websocket_channel(ws, semaphore_websocket_shutdown);
                        std::thread::spawn(move || {
                            let _connected = connected;
                            let client = WeylusClientHandler::new(
                                sender,
                                receiver,
                                || {
                                    if let Err(err) =
                                        sender_ui.blocking_send(Web2UiMessage::UInputInaccessible)
                                    {
                                        warn!(
                                            "Failed to send message 'UInputInaccessible': {err}."
                                        );
                                    }
                                },
                                Box::new(move |serial| {
                                    if let Err(err) = sender_profile
                                        .blocking_send(Web2UiMessage::ProfileSaved(serial))
                                    {
                                        warn!("Failed to send message 'ProfileSaved': {err}.");
                                    }
                                }),
                                config,
                            );
                            client.run();
                        });
                    }
                    Err(err) => {
                        warn!("Error in websocket connection: {err}");
                    }
                }
            });

            Ok(response.map(|r| r.boxed()))
        }
        "/style.css" => Ok(response_from_path_or_default(
            context.web_config.custom_style_css.as_ref(),
            STYLE_CSS,
            "text/css; charset=utf-8",
        )
        .await
        .map(|r| r.boxed())),
        "/lib.js" => Ok(response_from_path_or_default(
            context.web_config.custom_lib_js.as_ref(),
            LIB_JS,
            "text/javascript; charset=utf-8",
        )
        .await
        .map(|r| r.boxed())),
        "/weylus-mark.png" => Ok(response_from_bytes(MARK_PNG, "image/png").map(|r| r.boxed())),
        "/fonts/Geist-Regular.woff2" => {
            Ok(response_from_bytes(FONT_GEIST_REGULAR, "font/woff2").map(|r| r.boxed()))
        }
        "/fonts/Geist-Medium.woff2" => {
            Ok(response_from_bytes(FONT_GEIST_MEDIUM, "font/woff2").map(|r| r.boxed()))
        }
        "/fonts/Geist-SemiBold.woff2" => {
            Ok(response_from_bytes(FONT_GEIST_SEMIBOLD, "font/woff2").map(|r| r.boxed()))
        }
        "/fonts/GeistMono-Regular.woff2" => {
            Ok(response_from_bytes(FONT_GEISTMONO_REGULAR, "font/woff2").map(|r| r.boxed()))
        }
        "/fonts/GeistMono-Medium.woff2" => {
            Ok(response_from_bytes(FONT_GEISTMONO_MEDIUM, "font/woff2").map(|r| r.boxed()))
        }
        _ => Ok(response_not_found().map(|r| r.boxed())),
    }
}

#[derive(Clone)]
pub struct WebServerConfig {
    pub bind_addr: SocketAddr,
    pub access_code: Option<String>,
    pub custom_index_html: Option<PathBuf>,
    pub custom_access_html: Option<PathBuf>,
    pub custom_style_css: Option<PathBuf>,
    pub custom_lib_js: Option<PathBuf>,
    pub enable_custom_input_areas: bool,
}

struct Context<'a> {
    web_config: WebServerConfig,
    weylus_client_config: WeylusClientConfig,
    templates: Handlebars<'a>,
}

pub fn run(
    sender_ui: tokio::sync::mpsc::Sender<Web2UiMessage>,
    sender_startup: oneshot::Sender<WebStartUpMessage>,
    notify_shutdown: Arc<tokio::sync::Notify>,
    web_server_config: WebServerConfig,
    weylus_client_config: WeylusClientConfig,
) -> std::thread::JoinHandle<()> {
    let mut templates = Handlebars::new();
    templates
        .register_template_string("index", INDEX_HTML)
        .unwrap();

    let context = Context {
        web_config: web_server_config,
        weylus_client_config,
        templates,
    };
    std::thread::spawn(move || run_server(context, sender_ui, sender_startup, notify_shutdown))
}

#[tokio::main]
async fn run_server(
    context: Context<'static>,
    sender_ui: tokio::sync::mpsc::Sender<Web2UiMessage>,
    sender_startup: oneshot::Sender<WebStartUpMessage>,
    notify_shutdown: Arc<tokio::sync::Notify>,
) {
    let addr = context.web_config.bind_addr;

    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            let msg = format!("Failed to bind {addr}: {err}");
            error!("{msg}");
            let _ = sender_startup.send(WebStartUpMessage::Error(msg));
            return;
        }
    };

    sender_startup.send(WebStartUpMessage::Start).unwrap();

    let context = Arc::new(context);

    let broadcast_shutdown = Arc::new(tokio::sync::Notify::new());

    let num_clients = Arc::new(AtomicUsize::new(0));
    let notify_disconnect = Arc::new(tokio::sync::Notify::new());
    let semaphore_websocket_shutdown = Arc::new(tokio::sync::Semaphore::new(0));

    loop {
        let (tcp, remote_address) = tokio::select! {
            res = listener.accept() => {
                match res {
                    Ok(conn) => conn,
                    Err(err) => {
                        warn!("Connection failed: {err}.");
                        continue;
                    }
                }
            },
            _ = notify_shutdown.notified() => {
                info!("Webserver is shutting down.");
                broadcast_shutdown.notify_waiters();
                break;
            }
        };

        debug!(address = ?remote_address, "Client connected.");

        if let Err(err) = tcp.set_nodelay(true) {
            warn!("Failed to set TCP_NODELAY on connection ({remote_address}): {err}.");
        }

        let io = TokioIo::new(tcp);

        let sender_ui = sender_ui.clone();
        let broadcast_shutdown = broadcast_shutdown.clone();
        let context = context.clone();
        let num_clients = num_clients.clone();
        let semaphore_websocket_shutdown = semaphore_websocket_shutdown.clone();
        let notify_disconnect = notify_disconnect.clone();

        tokio::task::spawn(async move {
            let conn = http1::Builder::new().serve_connection(
                io,
                service_fn({
                    move |req| {
                        let context = context.clone();
                        let num_clients = num_clients.clone();
                        let semaphore_websocket_shutdown = semaphore_websocket_shutdown.clone();
                        let notify_disconnect = notify_disconnect.clone();
                        serve(
                            remote_address,
                            req,
                            context,
                            sender_ui.clone(),
                            num_clients,
                            semaphore_websocket_shutdown,
                            notify_disconnect,
                        )
                    }
                }),
            );

            let conn = conn.with_upgrades();

            tokio::select! {
                conn = conn => match conn {
                    Ok(_) => (),
                    Err(err) => {
                        warn!("Error polling connection ({remote_address}): {err}.")
                    }
                },
                _ = broadcast_shutdown.notified() => {
                    info!("Closing connection to: {remote_address}.");
                }
            }
        });
    }

    semaphore_websocket_shutdown.add_permits(num_clients.load(Ordering::Relaxed));

    loop {
        let remaining_clients = num_clients.load(Ordering::Relaxed);
        if remaining_clients == 0 {
            break;
        } else {
            debug!("Waiting for remaining clients ({remaining_clients}) to disconnect.");
        }
        tokio::select! {
            _ = notify_disconnect.notified() => (),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                semaphore_websocket_shutdown.add_permits(num_clients.load(Ordering::Relaxed));
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_code_must_match_when_set() {
        assert!(is_authorized(None, None));
        assert!(is_authorized(
            Some("a b&c"),
            Some("w=1&access_code=a+b%26c")
        ));
        assert!(!is_authorized(Some("secret"), Some("access_code=wrong")));
        assert!(!is_authorized(Some("secret"), Some("access_code=")));
        assert!(!is_authorized(Some("secret"), Some("w=1")));
        assert!(!is_authorized(Some("secret"), None));
    }

    #[test]
    fn only_our_own_page_may_open_a_websocket() {
        let allowed = |origin: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(HOST, "192.168.0.2:1701".parse().unwrap());
            if let Some(origin) = origin {
                headers.insert(ORIGIN, origin.parse().unwrap());
            }
            origin_allowed(&headers)
        };
        assert!(allowed(None), "native client");
        assert!(allowed(Some("http://192.168.0.2:1701")));
        assert!(!allowed(Some("https://evil.example")));
        assert!(!allowed(Some("http://192.168.0.2:8080")));
        assert!(!allowed(Some("null")));
    }

    #[test]
    fn a_panicking_client_is_no_longer_counted() {
        let count = Arc::new(AtomicUsize::new(0));
        let connected = ConnectedClient::new(count.clone(), Arc::default());
        assert_eq!(count.load(Ordering::Relaxed), 1);
        let client = std::thread::spawn(move || {
            let _connected = connected;
            panic!("expected by this test");
        });
        assert!(client.join().is_err());
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
}
