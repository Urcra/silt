//! The gateway a sandboxed agent's traffic leaves through (ADR 0093). It
//! answers as an HTTP proxy on a socket the sandbox reaches: it refuses what
//! the run's rules don't allow, passes the rest through unread, and reads
//! only requests to hosts it holds a credential for, to add it on the way
//! out. The credential never enters the sandbox.

mod ca;
mod graphql;
mod rules;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;

pub use ca::Ca;
pub use graphql::{Changes, GraphqlRule};
pub use rules::{Credential, Rules, matches};

type Body = BoxBody<Bytes, hyper::Error>;

/// One run's gateway.
pub struct Gateway {
    rules: Rules,
    ca: Arc<Ca>,
    upstream: Arc<rustls::ClientConfig>,
    /// Where it notes what it refused and the credentials it added.
    log: Option<PathBuf>,
}

impl Gateway {
    pub fn new(rules: Rules, ca: Arc<Ca>, log: Option<PathBuf>) -> Self {
        Self { rules, ca, upstream: Arc::new(upstream_config(None)), log }
    }

    /// The same, trusting only `root` upstream, for tests.
    pub fn trusting(rules: Rules, ca: Arc<Ca>, root: rustls::pki_types::CertificateDer<'static>) -> Self {
        Self { rules, ca, upstream: Arc::new(upstream_config(Some(root))), log: None }
    }

    /// Answers the requests on one connection from the sandbox.
    pub async fn answer<S>(self: Arc<Self>, stream: S)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let service = service_fn(move |request| {
            let gateway = self.clone();
            async move { Ok::<_, Infallible>(gateway.route(request).await) }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .preserve_header_case(true)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await;
    }

    async fn route(self: Arc<Self>, request: Request<Incoming>) -> Response<Body> {
        if let Some(token) = &self.rules.proxy_token {
            let given = request.headers().get(hyper::header::PROXY_AUTHORIZATION).and_then(|value| value.to_str().ok());
            if given != Some(proxy_authorization(token).as_str()) {
                let mut response =
                    refuse(StatusCode::PROXY_AUTHENTICATION_REQUIRED, "Silt's gateway answers its own sandboxes only");
                response
                    .headers_mut()
                    .insert(hyper::header::PROXY_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"silt\""));
                return response;
            }
        }
        let Some(authority) = request.uri().authority().cloned() else {
            return refuse(StatusCode::BAD_REQUEST, "the gateway only takes requests for a host, as a proxy does");
        };
        let host = authority.host().trim_start_matches('[').trim_end_matches(']').to_owned();
        let tls = request.method() == Method::CONNECT;
        let port = authority.port_u16().unwrap_or(if tls { 443 } else { 80 });
        let addresses = match self.check(&host, port).await {
            Ok(addresses) => addresses,
            Err(reason) => {
                self.note(&host, port, Some(&reason), false);
                return refuse(StatusCode::FORBIDDEN, &format!("Silt's gateway refused {host}: {reason}"));
            }
        };
        if !tls {
            return self.forward(request, &host, port, &addresses, false).await;
        }
        let gateway = self.clone();
        tokio::spawn(async move {
            let Ok(upgraded) = hyper::upgrade::on(request).await else { return };
            let client = TokioIo::new(upgraded);
            if gateway.rules.terminates(&host) {
                gateway.read_through(client, host, port, addresses).await;
                return;
            }
            let connecting = Instant::now();
            match TcpStream::connect(&*addresses).await {
                Ok(mut server) => {
                    log_upstream(&Method::CONNECT, &host, port, Ok(None), connecting.elapsed());
                    let mut client = client;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    let _ = server.shutdown().await;
                }
                Err(error) => log_upstream(&Method::CONNECT, &host, port, Err(&error.to_string()), connecting.elapsed()),
            }
        });
        Response::new(empty())
    }

    /// Where `host` may be reached, to try in turn, or why not.
    async fn check(&self, host: &str, port: u16) -> Result<Arc<[SocketAddr]>, String> {
        self.rules.host_allowed(host)?;
        let found = tokio::net::lookup_host((host, port)).await.map_err(|error| format!("{host} couldn't be found: {error}"))?;
        let addresses: Vec<SocketAddr> = found.collect();
        if let Some(address) = addresses.iter().find(|address| !self.rules.address_allowed(address.ip())) {
            return Err(format!(
                "{host} is {}, which sandboxes never reach: this machine, its networks and cloud metadata stay out",
                address.ip()
            ));
        }
        if addresses.is_empty() {
            return Err(format!("{host} has no address"));
        }
        Ok(addresses.into())
    }

    /// Reads the client's requests over TLS, as `host`, to add credentials.
    async fn read_through(
        self: Arc<Self>,
        client: TokioIo<hyper::upgrade::Upgraded>,
        host: String,
        port: u16,
        addresses: Arc<[SocketAddr]>,
    ) {
        let Ok(leaf) = self.ca.leaf(&host) else { return };
        let mut config =
            match rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
            {
                Ok(builder) => builder.with_no_client_auth().with_cert_resolver(Arc::new(Fixed(leaf))),
                Err(_) => return,
            };
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let Ok(tls) = tokio_rustls::TlsAcceptor::from(Arc::new(config)).accept(client).await else { return };
        let gateway = self.clone();
        let service = service_fn(move |request| {
            let gateway = gateway.clone();
            let host = host.clone();
            let addresses = addresses.clone();
            async move { Ok::<_, Infallible>(gateway.forward(request, &host, port, &addresses, true).await) }
        });
        let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(tls), service).await;
    }

    /// Sends `request` on to `host`, with the credentials its rules add.
    async fn forward(
        &self,
        mut request: Request<Incoming>,
        host: &str,
        port: u16,
        addresses: &[SocketAddr],
        tls: bool,
    ) -> Response<Body> {
        let method = request.method().clone();
        let path = request.uri().path().to_owned();
        let headers = request.headers_mut();
        headers.remove("proxy-authorization");
        headers.remove("proxy-connection");
        let mut added = false;
        for credential in self.rules.credentials_for(host, &path) {
            if let (Ok(name), Ok(value)) =
                (HeaderName::from_bytes(credential.header.as_bytes()), HeaderValue::from_str(&credential.value))
            {
                headers.insert(name, value);
                added = true;
            }
        }
        if !headers.contains_key(hyper::header::HOST)
            && let Ok(value) =
                HeaderValue::from_str(&if port == 443 || port == 80 { host.to_owned() } else { format!("{host}:{port}") })
        {
            headers.insert(hyper::header::HOST, value);
        }
        // Origin-form, as a server expects it.
        if let Some(target) = request.uri().path_and_query().cloned()
            && let Ok(uri) = target.as_str().parse()
        {
            *request.uri_mut() = uri;
        }
        let rule = self.rules.graphql_for(host, &path).cloned();
        let request = match &rule {
            Some(rule) => match read_graphql(request, rule).await {
                Ok(request) => request,
                Err(why) => {
                    self.note(host, port, Some(&why), false);
                    return refuse_graphql(&why);
                }
            },
            None => request.map(|body| body.boxed()),
        };
        self.note(host, port, None, added);
        let sending = Instant::now();
        let sent = self.send(request, host, addresses, tls).await;
        let answer = sent.as_ref().map(|response| Some(response.status())).map_err(String::as_str);
        log_upstream(&method, host, port, answer, sending.elapsed());
        let response = match sent {
            Ok(response) => response,
            Err(error) => return refuse(StatusCode::BAD_GATEWAY, &format!("Silt's gateway couldn't reach {host}: {error}")),
        };
        let Some(rule) = rule.filter(|rule| !rule.data.is_empty()) else {
            return response.map(|body| body.boxed());
        };
        // What a data rule keeps from agents is checked before any of it
        // reaches the sandbox.
        let (parts, body) = response.into_parts();
        let Ok(collected) = http_body_util::Limited::new(body, ANSWER_LIMIT).collect().await else {
            return refuse_graphql("its answer was too large, or broke off, to check");
        };
        let bytes = collected.to_bytes();
        if let Err(why) = rule.answer(&bytes) {
            self.note(host, port, Some(&why), false);
            return refuse_graphql(&why);
        }
        Response::from_parts(parts, Full::new(bytes).map_err(|never| match never {}).boxed())
    }

    async fn send(
        &self,
        request: Request<Body>,
        host: &str,
        addresses: &[SocketAddr],
        tls: bool,
    ) -> Result<Response<Incoming>, String> {
        let tcp = TcpStream::connect(addresses).await.map_err(|error| error.to_string())?;
        if tls {
            let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|error| error.to_string())?;
            let stream = tokio_rustls::TlsConnector::from(self.upstream.clone())
                .connect(name, tcp)
                .await
                .map_err(|error| error.to_string())?;
            send_on(TokioIo::new(stream), request).await
        } else {
            send_on(TokioIo::new(tcp), request).await
        }
    }

    fn note(&self, host: &str, port: u16, refused: Option<&str>, credential: bool) {
        let Some(log) = &self.log else { return };
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis());
        let line =
            serde_json::json!({ "time_ms": time, "host": host, "port": port, "refused": refused, "credential": credential });
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes());
        }
    }
}

/// An upstream answer this slow is logged.
const SLOW_UPSTREAM: Duration = Duration::from_secs(5);

/// What the daemon's log says of a request sent upstream.
#[derive(Debug, PartialEq, Eq)]
enum Upstream {
    Failed,
    Slow,
}

/// Whether a request upstream is worth the log: one that failed, or was
/// slow to be answered. `answer` is its status, none for a tunnel, or why
/// it went unanswered.
fn upstream_news(answer: Result<Option<StatusCode>, &str>, took: Duration) -> Option<Upstream> {
    match answer {
        Err(_) => Some(Upstream::Failed),
        Ok(Some(status)) if status.is_server_error() => Some(Upstream::Failed),
        Ok(_) if took >= SLOW_UPSTREAM => Some(Upstream::Slow),
        Ok(_) => None,
    }
}

/// Logs a request upstream worth it, by its host alone: its path and query
/// may carry secrets.
fn log_upstream(method: &Method, host: &str, port: u16, answer: Result<Option<StatusCode>, &str>, took: Duration) {
    let (status, ms) = (answer.ok().flatten().map(|status| status.as_u16()), took.as_millis());
    match upstream_news(answer, took) {
        Some(Upstream::Failed) => {
            tracing::warn!(method = %method, host, port, status, ms, error = answer.err(), "an upstream request failed");
        }
        Some(Upstream::Slow) => tracing::info!(method = %method, host, port, status, ms, "an upstream request was slow"),
        None => {}
    }
}

/// Passes one connection from the sandbox to `port` on this machine: a port
/// a workspace hands its sandboxes, such as a dev database's.
pub async fn forward_port<S>(mut client: S, port: u16)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    if let Ok(mut server) = TcpStream::connect(("127.0.0.1", port)).await {
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    }
}

async fn send_on<T>(io: TokioIo<T>, request: Request<Body>) -> Result<Response<Incoming>, String>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io).await.map_err(|error| error.to_string())?;
    tokio::spawn(connection);
    sender.send_request(request).await.map_err(|error| error.to_string())
}

/// The certificate for the one host a connection asked for.
#[derive(Debug)]
struct Fixed(Arc<rustls::sign::CertifiedKey>);

impl rustls::server::ResolvesServerCert for Fixed {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// What the gateway trusts upstream: the system's roots and the public
/// ones; or only `root`, for tests.
fn upstream_config(root: Option<rustls::pki_types::CertificateDer<'static>>) -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    match root {
        Some(root) => {
            let _ = roots.add(root);
        }
        // The system's, which a company's own roots may be among, and the
        // public ones besides, where `SSL_CERT_FILE` names a store without them.
        None => {
            for certificate in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(certificate);
            }
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
    }
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap_or_else(|_| {
            rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .expect("TLS 1.3")
        });
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

/// The `Proxy-Authorization` a request carries with `token` as its proxy
/// URL's password, `http://silt:TOKEN@127.0.0.1:PORT`.
pub fn proxy_authorization(token: &str) -> String {
    use base64::Engine as _;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("silt:{token}")))
}

/// The most of a GraphQL request, and of its answer, the gateway reads.
const REQUEST_LIMIT: usize = 1 << 20;
const ANSWER_LIMIT: usize = 16 << 20;

/// `request` read whole and checked against `rule`, ready to send on.
async fn read_graphql(request: Request<Incoming>, rule: &GraphqlRule) -> Result<Request<Body>, String> {
    if request.headers().contains_key(hyper::header::UPGRADE) {
        return Err("a subscription's socket can't be read, so isn't let through".into());
    }
    let (parts, body) = request.into_parts();
    let bytes = http_body_util::Limited::new(body, REQUEST_LIMIT)
        .collect()
        .await
        .map_err(|_| "the request was too large, or broke off, to check".to_owned())?
        .to_bytes();
    let content_type = parts.headers.get(hyper::header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    rule.request(parts.method.as_str(), parts.uri.query(), content_type, &bytes)?;
    Ok(Request::from_parts(parts, Full::new(bytes).map_err(|never| match never {}).boxed()))
}

/// A refusal a GraphQL client shows as an error.
fn refuse_graphql(why: &str) -> Response<Body> {
    let said = serde_json::json!({"errors": [{"message": format!("Silt's gateway refused it: {why}")}]}).to_string();
    let mut response = Response::new(Full::new(Bytes::from(said)).map_err(|never| match never {}).boxed());
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(hyper::header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert("x-silt-gateway", HeaderValue::from_static("refused"));
    response
}

fn empty() -> Body {
    Full::new(Bytes::new()).map_err(|never| match never {}).boxed()
}

fn refuse(status: StatusCode, said: &str) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::from(format!("{said}\n"))).map_err(|never| match never {}).boxed());
    *response.status_mut() = status;
    response.headers_mut().insert("x-silt-gateway", HeaderValue::from_static("refused"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_failed_or_slow_requests_upstream_are_logged() {
        let quick = Duration::from_millis(300);
        assert_eq!(upstream_news(Ok(Some(StatusCode::OK)), quick), None);
        assert_eq!(upstream_news(Ok(Some(StatusCode::NOT_FOUND)), quick), None, "the host answered");
        assert_eq!(upstream_news(Ok(None), quick), None);
        assert_eq!(upstream_news(Ok(Some(StatusCode::OK)), SLOW_UPSTREAM), Some(Upstream::Slow));
        assert_eq!(upstream_news(Ok(None), SLOW_UPSTREAM), Some(Upstream::Slow), "a tunnel slow to connect");
        assert_eq!(upstream_news(Ok(Some(StatusCode::SERVICE_UNAVAILABLE)), quick), Some(Upstream::Failed));
        assert_eq!(upstream_news(Err("connection refused"), quick), Some(Upstream::Failed));
    }
}
