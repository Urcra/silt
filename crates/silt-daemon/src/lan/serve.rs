//! The network listener's sockets (ADR 0112): HTTPS for paired phones,
//! and plain HTTP that serves only the authority's certificate. Handshakes
//! run each in a task of their own, so a slow one holds up no other.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::LanScope;
use super::certs::Current;
use super::tailscale::is_tailscale_ip;

/// How long a phone has to finish its TLS handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Handshakes done, waiting for the server to take them.
const READY: usize = 64;

/// Listens on every interface, IPv4, at `port`.
pub(crate) async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await
}

/// Listens on a specific address and port (such as a Tailscale IPv6 address).
pub(crate) async fn bind_ip(ip: IpAddr, port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::new(ip, port)).await
}

/// Whether a connection from `address` can come from the network the phones
/// are on: a private, link-local or shared (carrier NAT, Tailscale) address,
/// or this machine. On a server or a public Wi-Fi, the listener is reachable
/// from further away; those connections are dropped unanswered.
pub(crate) fn nearby(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => {
            let shared = v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64;
            v4.is_private() || v4.is_loopback() || v4.is_link_local() || shared
        }
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Whether a connection from `address` is allowed under `scope`.
pub(crate) fn allowed_for_scope(address: IpAddr, scope: LanScope) -> bool {
    let canonical = address.to_canonical();
    match scope {
        LanScope::Both => nearby(canonical),
        LanScope::Lan => nearby(canonical) && !is_tailscale_ip(canonical),
        LanScope::Tailscale => is_tailscale_ip(canonical) || canonical.is_loopback(),
    }
}

/// A listener that takes only connections permitted by the current [`LanScope`].
pub(crate) struct Nearby {
    listener: TcpListener,
    scope: Arc<RwLock<LanScope>>,
}

impl axum::serve::Listener for Nearby {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, peer) = axum::serve::Listener::accept(&mut self.listener).await;
            let scope = *self.scope.read().expect("lock");
            if allowed_for_scope(peer.ip(), scope) {
                return (stream, peer);
            }
            tracing::debug!(%peer, ?scope, "dropped a connection outside the allowed network scope");
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// Where a phone's connection came from, and which local interface received it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Peer {
    pub(crate) remote: SocketAddr,
    pub(crate) local: SocketAddr,
}

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, Handshaken>> for Peer {
    fn connect_info(stream: axum::serve::IncomingStream<'_, Handshaken>) -> Self {
        *stream.remote_addr()
    }
}

/// Connections whose handshake is done, for axum to serve.
pub(crate) struct Handshaken {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, Peer)>,
    local: SocketAddr,
}

impl axum::serve::Listener for Handshaken {
    type Io = TlsStream<TcpStream>;
    type Addr = Peer;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(ready) => ready,
            // The accepting task stopped: so does the server, with it.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(Peer { remote: self.local, local: self.local })
    }
}

/// Serves `app` over TLS with the current certificate(s).
pub(crate) fn secure(
    listener: TcpListener,
    current: Arc<Current>,
    scope: Arc<RwLock<LanScope>>,
    app: Router,
) -> tokio::task::AbortHandle {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map(|builder| builder.with_no_client_auth().with_cert_resolver(current));
    let mut config = match config {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(%error, "could not set up TLS for phones on the network");
            return tokio::spawn(async {}).abort_handle();
        }
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let local = listener.local_addr().unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
    let (sender, ready) = mpsc::channel(READY);
    tokio::spawn(async move {
        let accepting = async {
            loop {
                let Ok((stream, remote)) = listener.accept().await else {
                    // Out of files, say: let some close rather than spin.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let current_scope = *scope.read().expect("lock");
                if !allowed_for_scope(remote.ip(), current_scope) {
                    tracing::debug!(%remote, ?current_scope, "dropped a connection outside the allowed network scope");
                    continue;
                }
                let local_addr = stream.local_addr().unwrap_or(local);
                let peer = Peer { remote, local: local_addr };
                let (acceptor, sender) = (acceptor.clone(), sender.clone());
                tokio::spawn(async move {
                    if let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE, acceptor.accept(stream)).await {
                        let _ = sender.send((tls, peer)).await;
                    }
                });
            }
        };
        let serving = axum::serve(Handshaken { ready, local }, app.into_make_service_with_connect_info::<Peer>());
        tokio::select! {
            () = accepting => {}
            served = serving.into_future() => {
                if let Err(error) = served {
                    tracing::warn!(%error, "the network listener stopped");
                }
            }
        }
    })
    .abort_handle()
}

/// Serves `app` over plain HTTP.
pub(crate) fn plain(listener: TcpListener, scope: Arc<RwLock<LanScope>>, app: Router) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        if let Err(error) = axum::serve(Nearby { listener, scope }, app).await {
            tracing::warn!(%error, "the certificate's page stopped");
        }
    })
    .abort_handle()
}

#[cfg(test)]
mod tests {
    use super::{LanScope, allowed_for_scope, nearby};

    #[test]
    fn only_the_local_network_is_nearby() {
        for address in [
            "192.168.1.40",
            "10.0.0.5",
            "172.16.3.1",
            "100.101.102.103",
            "169.254.1.1",
            "127.0.0.1",
            "::1",
            "fd12::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.1.40",
        ] {
            assert!(nearby(address.parse().expect("address")), "{address}");
        }
        for address in ["8.8.8.8", "93.184.215.14", "100.128.0.1", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!nearby(address.parse().expect("address")), "{address}");
        }
    }

    #[test]
    fn scope_filters_lan_and_tailscale_peers() {
        let lan = "192.168.1.40".parse().unwrap();
        let ts_v4 = "100.101.102.103".parse().unwrap();
        let ts_v6 = "fd7a:115c:a1e0::42".parse().unwrap();
        let public = "93.184.215.14".parse().unwrap();
        let loopback = "127.0.0.1".parse().unwrap();

        assert!(allowed_for_scope(lan, LanScope::Both));
        assert!(allowed_for_scope(ts_v4, LanScope::Both));
        assert!(allowed_for_scope(ts_v6, LanScope::Both));
        assert!(!allowed_for_scope(public, LanScope::Both));

        assert!(allowed_for_scope(lan, LanScope::Lan));
        assert!(!allowed_for_scope(ts_v4, LanScope::Lan));
        assert!(!allowed_for_scope(ts_v6, LanScope::Lan));
        assert!(allowed_for_scope(loopback, LanScope::Lan));

        assert!(!allowed_for_scope(lan, LanScope::Tailscale));
        assert!(allowed_for_scope(ts_v4, LanScope::Tailscale));
        assert!(allowed_for_scope(ts_v6, LanScope::Tailscale));
        assert!(allowed_for_scope(loopback, LanScope::Tailscale));
        assert!(!allowed_for_scope(public, LanScope::Tailscale));
    }
}
