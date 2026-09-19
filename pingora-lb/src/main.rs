//! pingora-lb
//!
//! Round-robin load balancer over a fixed set of upstreams, with a background
//! health-check service that periodically TCP-probes each backend.
//!
//! Try it:
//!   # In three terminals, run little upstreams:
//!   python3 -m http.server 9001
//!   python3 -m http.server 9002
//!   python3 -m http.server 9003
//!
//!   RUST_LOG=info cargo run -p pingora-lb
//!   curl -s http://127.0.0.1:8082/  # round-robins
use async_trait::async_trait;
use log::info;
use pingora_core::{server::Server, services::background::background_service, Result};
use pingora_load_balancing::{health_check::TcpHealthCheck, selection::RoundRobin, LoadBalancer};
use pingora_proxy::{http_proxy_service, ProxyHttp, Session};
use std::sync::Arc;
use std::time::Duration;

pub struct LB(Arc<LoadBalancer<RoundRobin>>);

#[async_trait]
impl ProxyHttp for LB {
    type CTX = ();
    fn new_ctx(&self) {}

    async fn upstream_peer(
        &self,
        _session: &mut Session,
        _ctx: &mut (),
    ) -> Result<Box<pingora_core::upstreams::peer::HttpPeer>> {
        // Pick a healthy backend round-robin.
        let upstream = self
            .0
            .select(b"", 256) // key, max retries — empty key = pure RR
            .expect("no healthy upstream");

        info!("forwarding to {upstream:?}");
        Ok(Box::new(pingora_core::upstreams::peer::HttpPeer::new(
            upstream,
            false,
            String::new(),
        )))
    }
}

fn main() -> Result<()> {
    env_logger::init();

    let mut server = Server::new(None)?;
    server.bootstrap();

    // Backend set — adjust to your local servers.
    let mut upstreams =
        LoadBalancer::try_from_iter(["127.0.0.1:9001", "127.0.0.1:9002", "127.0.0.1:9003"])
            .unwrap();

    // Plug in a TCP health check that runs every second.
    let hc = TcpHealthCheck::new();
    upstreams.set_health_check(hc);
    upstreams.health_check_frequency = Some(Duration::from_secs(1));

    // Wrap LB in a background service so its health checker runs.
    let bg = background_service("health-check", upstreams);
    let upstreams = bg.task();

    let mut proxy = http_proxy_service(&server.configuration, LB(upstreams));
    proxy.add_tcp("0.0.0.0:8082");

    server.add_service(bg);
    server.add_service(proxy);
    server.run_forever();
}
