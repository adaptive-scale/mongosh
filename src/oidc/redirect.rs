//! The local web server that the browser returns to after the sign-in.

use std::{
    convert::Infallible,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::Duration,
};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header::{HeaderValue, CONNECTION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, LOCATION, REFERRER_POLICY},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{oneshot, Notify},
    task::JoinSet,
};
use url::Url;

use super::{secret, OidcError, Result};
use crate::session_log::OidcEvent;

const FORM_LIMIT: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How often to try another port when the user leaves the choice open.
const PORT_ATTEMPTS: usize = 10;

type Outcome = Result<Vec<(String, String)>>;

struct Shared {
    redirect_uri: Url,
    state: String,
    /// The path that leads to the provider.
    start: String,
    /// The path that shows that signing in worked.
    success: String,
    target: Mutex<Option<String>>,
    visited: Notify,
    /// The parameters from the provider, once it accepted the sign-in.
    accepted: Mutex<Option<Vec<(String, String)>>>,
    /// Whether the browser got the page about that.
    shown: AtomicBool,
    outcome: Mutex<Option<oneshot::Sender<Outcome>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops accepting connections when dropped.
pub(super) struct RedirectServer {
    shared: Arc<Shared>,
    outcome: oneshot::Receiver<Outcome>,
    _listeners: JoinSet<()>,
}

fn listen_error(error: &io::Error, address: &str) -> OidcError {
    OidcError::new(match error.kind() {
        io::ErrorKind::AddrInUse => format!("listen EADDRINUSE: address already in use {address}"),
        io::ErrorKind::PermissionDenied => format!("listen EACCES: permission denied {address}"),
        _ => format!("Could not listen on {address}: {error}"),
    })
}

/// Listen on the same port of every address. Another program must not get the
/// response because it listens on, for example, the IPv6 address.
async fn bind_all(addresses: &[SocketAddr], port: u16) -> Result<Vec<TcpListener>> {
    let mut port = port;
    let mut listeners = Vec::new();
    let mut unavailable = None;
    for address in addresses {
        let address = SocketAddr::new(address.ip(), port);
        match TcpListener::bind(address).await {
            Ok(listener) => {
                port = listener.local_addr().map_err(|error| listen_error(&error, &address.to_string()))?.port();
                listeners.push(listener);
            }
            // The name can have an IPv6 address on a system without IPv6.
            Err(error) if matches!(error.kind(), io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported) => {
                unavailable = Some(listen_error(&error, &address.to_string()));
            }
            Err(error) => return Err(listen_error(&error, &address.to_string())),
        }
    }
    match unavailable {
        Some(error) if listeners.is_empty() => Err(error),
        _ => Ok(listeners),
    }
}

async fn bind(url: &Url) -> Result<Vec<TcpListener>> {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let port = url.port_or_known_default().unwrap_or(80);
    let mut addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| OidcError::new(format!("DNS query for {host} failed: {error}")))?
        .collect();
    addresses.sort();
    addresses.dedup();
    if addresses.is_empty() {
        return Err(OidcError::new(format!("DNS query for {host} returned no results")));
    }
    let mut attempts = if port == 0 { PORT_ATTEMPTS } else { 1 };
    loop {
        attempts -= 1;
        match bind_all(&addresses, port).await {
            Err(_) if attempts > 0 => {}
            result => return result,
        }
    }
}

impl RedirectServer {
    pub(super) async fn listen(redirect_uri: &str, state: String) -> Result<Self> {
        let mut redirect_uri = Url::parse(redirect_uri).map_err(|_| OidcError::new("Invalid URL"))?;
        if redirect_uri.scheme() != "http" {
            let message = format!("Cannot handle listening on non-HTTP URL, got {}:", redirect_uri.scheme());
            return Err(OidcError::new(message));
        }
        let listeners = bind(&redirect_uri).await?;
        if let Some(address) = listeners.first().and_then(|listener| listener.local_addr().ok()) {
            let _ = redirect_uri.set_port(Some(address.port()));
        }
        OidcEvent::Listening.log(Some(mongodb::bson::doc! { "url": redirect_uri.as_str() }));
        let (sender, outcome) = oneshot::channel();
        let shared = Arc::new(Shared {
            redirect_uri,
            state,
            start: format!("/redirect/{}", secret()),
            success: format!("/success/{}", secret()),
            target: Mutex::default(),
            visited: Notify::new(),
            accepted: Mutex::default(),
            shown: AtomicBool::new(false),
            outcome: Mutex::new(Some(sender)),
        });
        let mut tasks = JoinSet::new();
        for listener in listeners {
            let shared = shared.clone();
            tasks.spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => drop(tokio::spawn(serve(stream, shared.clone()))),
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                }
            });
        }
        Ok(Self { shared, outcome, _listeners: tasks })
    }

    /// The URL that the provider sends the browser back to, with the actual port.
    pub(super) fn redirect_uri(&self) -> &Url {
        &self.shared.redirect_uri
    }

    /// The local URL that leads the browser to the provider.
    pub(super) fn redirect_to(&self, target: String) -> String {
        *lock(&self.shared.target) = Some(target);
        let mut url = self.shared.redirect_uri.clone();
        url.set_query(None);
        url.set_path(&self.shared.start);
        url.into()
    }

    /// Wait until the browser asks for that URL.
    pub(super) async fn visited(&self) {
        self.shared.visited.notified().await;
    }

    /// Wait until the user signed in.
    pub(super) async fn authorization_code(&mut self, issuer: &str) -> Result<String> {
        let parameters = (&mut self.outcome).await.map_err(|_| OidcError::new("The local server stopped"))??;
        // RFC 9207: the response can come from another provider that the user has.
        if parameter(&parameters, "iss").is_some_and(|sender| sender != issuer) {
            return Err(OidcError::new("unexpected \"iss\" (issuer) response parameter value"));
        }
        let code = parameter(&parameters, "code").map(str::to_owned);
        code.ok_or_else(|| OidcError::new("the response of the provider has no \"code\""))
    }
}

fn parameter<'a>(parameters: &'a [(String, String)], name: &str) -> Option<&'a str> {
    parameters.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

async fn serve(stream: TcpStream, shared: Arc<Shared>) {
    let service = service_fn(|request| {
        let shared = &shared;
        async move { Ok::<_, Infallible>(shared.respond(request).await) }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(REQUEST_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service);
    let _ = connection.await;
    // The browser has the last page now, so the shell can go on and even exit.
    if shared.shown.load(Ordering::SeqCst) {
        if let Some(parameters) = lock(&shared.accepted).clone() {
            shared.finish(Ok(parameters));
        }
    }
}

impl Shared {
    fn finish(&self, outcome: Outcome) {
        if let Some(sender) = lock(&self.outcome).take() {
            let _ = sender.send(outcome);
        }
    }

    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = request.uri().path();
        if request.method() == Method::GET && path == self.start {
            if let Some(target) = lock(&self.target).clone() {
                self.visited.notify_one();
                return redirect(StatusCode::TEMPORARY_REDIRECT, &target);
            }
        }
        if path == self.redirect_uri.path() {
            return self.receive(request).await;
        }
        if request.method() == Method::GET && path == self.success && lock(&self.accepted).is_some() {
            self.shown.store(true, Ordering::SeqCst);
            return page(StatusCode::OK, "You are signed in", &["You can close this window and return to mongo-sh."]);
        }
        page(StatusCode::NOT_FOUND, "Page not found", &[])
    }

    /// Take the response of the provider.
    async fn receive(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let parameters: Vec<(String, String)> = match *request.method() {
            Method::GET => {
                url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()).into_owned().collect()
            }
            Method::POST => match Limited::new(request.into_body(), FORM_LIMIT).collect().await {
                Ok(body) => url::form_urlencoded::parse(&body.to_bytes()).into_owned().collect(),
                Err(_) => return failure(StatusCode::BAD_REQUEST, "invalid_request", None),
            },
            _ => return failure(StatusCode::METHOD_NOT_ALLOWED, "invalid_method", Some("Invalid HTTP Method")),
        };
        // Only the provider knows the state, so this ignores what other pages send.
        if parameter(&parameters, "state") != Some(&self.state) {
            OidcEvent::CallbackRejected.log(None);
            return failure(StatusCode::FORBIDDEN, "state_mismatch", None);
        }
        if let Some(error) = parameter(&parameters, "error") {
            OidcEvent::CallbackRejected.log(Some(mongodb::bson::doc! { "errorCode": error }));
            let description = parameter(&parameters, "error_description").filter(|text| !text.is_empty());
            let message = format!("{error}: {}", description.unwrap_or("[no details]"));
            self.finish(Err(OidcError::new(message.replace(char::is_control, ""))));
            return failure(StatusCode::OK, error, description);
        }
        let mut accepted = lock(&self.accepted);
        if accepted.as_ref().is_some_and(|earlier| parameter(earlier, "code") != parameter(&parameters, "code")) {
            let description = "A different authentication code was already received by the application";
            return failure(StatusCode::CONFLICT, "already_received_code", Some(description));
        }
        OidcEvent::CallbackAccepted.log(None);
        accepted.get_or_insert(parameters);
        // Another address, so that the code does not stay in the browser's history.
        redirect(StatusCode::SEE_OTHER, &self.success)
    }
}

fn response(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("close"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn redirect(status: StatusCode, target: &str) -> Response<Full<Bytes>> {
    let Ok(target) = HeaderValue::from_str(target) else {
        return page(StatusCode::INTERNAL_SERVER_ERROR, "Invalid address", &[]);
    };
    let mut response = response(status, String::new());
    response.headers_mut().insert(LOCATION, target);
    response
}

fn failure(status: StatusCode, error: &str, description: Option<&str>) -> Response<Full<Bytes>> {
    let error = format!("Error: {error}");
    let lines: Vec<&str> = std::iter::once(error.as_str()).chain(description).collect();
    page(status, "Signing in failed", &lines)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn page(status: StatusCode, title: &str, lines: &[&str]) -> Response<Full<Bytes>> {
    let lines: String = lines.iter().map(|line| format!("<p>{}</p>", escape(line))).collect();
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title} - mongo-sh</title>\
         <style>body{{font:1rem/1.5 system-ui,sans-serif;margin:20vh auto;max-width:36rem;padding:0 1rem;color-scheme:light dark}}</style>\
         </head><body><h1>{title}</h1>{lines}</body></html>",
    );
    response(status, html)
}
