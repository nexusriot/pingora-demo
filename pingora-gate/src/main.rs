//! pingora-gate
//!
//! API gateway in front of a single upstream that enforces:
//!   * API-key auth — `x-api-key: secret123` (or `?api_key=secret123`)
//!     Missing/bad key -> 401.
//!   * Per-client-IP token-bucket rate limit, default 5 requests/second.
//!     Exceeded -> 429.
//!
//! Both checks happen in `request_filter` and short-circuit the proxy
//! by writing a response and returning `Ok(true)`.
//!
//! Try it:
//!   RUST_LOG=info cargo run -p pingora-gate
//!   curl -i http://127.0.0.1:8085/                       # 401
//!   curl -i -H 'x-api-key: secret123' http://127.0.0.1:8085/
//!   for i in $(seq 1 20); do curl -s -o /dev/null -w "%{http_code}\n" \
//!       -H 'x-api-key: secret123' http://127.0.0.1:8085/; done
use async_trait::async_trait;
use dashmap::DashMap;
use http::StatusCode;
use log::info;
use once_cell::sync::Lazy;
use pingora_core::{server::Server, upstreams::peer::HttpPeer, Result};
use pingora_http::ResponseHeader;
use pingora_proxy::{http_proxy_service, ProxyHttp, Session};
use std::net::IpAddr;
use std::time::Instant;

const API_KEY: &str = "secret123";
const RATE_PER_SEC: f64 = 5.0;
const BURST: f64 = 5.0;

/// A simple token-bucket entry.
#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

static BUCKETS: Lazy<DashMap<IpAddr, Bucket>> = Lazy::new(DashMap::new);

/// Returns true if the request is allowed (a token was consumed).
fn check_rate(ip: IpAddr) -> bool {
    let now = Instant::now();
    let mut entry = BUCKETS.entry(ip).or_insert(Bucket { tokens: BURST, last: now });
    let elapsed = now.duration_since(entry.last).as_secs_f64();
    entry.tokens = (entry.tokens + elapsed * RATE_PER_SEC).min(BURST);
    entry.last = now;
    if entry.tokens >= 1.0 {
        entry.tokens -= 1.0;
        true
    } else {
        false
    }
}

fn extract_key(session: &Session) -> Option<String> {
    let hdr = session.req_header();
    if let Some(v) = hdr.headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    // Fallback to ?api_key= query param.
    hdr.uri.query().and_then(|q| {
        q.split('&').find_map(|kv| {
            let mut it = kv.splitn(2, '=');
            match (it.next(), it.next()) {
                (Some("api_key"), Some(v)) => Some(v.to_string()),
                _ => None,
            }
        })
    })
}

async fn deny(session: &mut Session, status: StatusCode, msg: &str) -> Result<bool> {
    let body = format!("{{\"error\":\"{msg}\"}}");
    let body_bytes = body.into_bytes();
    let mut resp = ResponseHeader::build(status, Some(3))?;
    resp.insert_header("content-type", "application/json")?;
    resp.insert_header("content-length", body_bytes.len().to_string())?;
    session.write_response_header(Box::new(resp), false).await?;
    session
        .write_response_body(Some(body_bytes.into()), true)
        .await?;
    Ok(true)
}

struct Gate;

#[async_trait]
impl ProxyHttp for Gate {
    type CTX = ();
    fn new_ctx(&self) {}

    async fn request_filter(&self, session: &mut Session, _ctx: &mut ()) -> Result<bool> {
        // 1) Auth
        match extract_key(session).as_deref() {
            Some(k) if k == API_KEY => {}
            _ => {
                info!("denied: missing/bad api key");
                return deny(session, StatusCode::UNAUTHORIZED, "unauthorized").await;
            }
        }

        // 2) Rate limit per client IP. Pingora exposes the socket address.
        let ip = session
            .client_addr()
            .and_then(|a| a.as_inet().map(|s| s.ip()))
            .unwrap_or_else(|| "0.0.0.0".parse().unwrap());

        if !check_rate(ip) {
            info!("denied: rate limit ip={ip}");
            return deny(session, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        }

        Ok(false)
    }

    async fn upstream_peer(
        &self,
        _session: &mut Session,
        _ctx: &mut (),
    ) -> Result<Box<HttpPeer>> {
        Ok(Box::new(HttpPeer::new(("127.0.0.1", 9020), false, String::new())))
    }
}

fn main() -> Result<()> {
    env_logger::init();

    let mut server = Server::new(None)?;
    server.bootstrap();

    let mut svc = http_proxy_service(&server.configuration, Gate);
    svc.add_tcp("0.0.0.0:8085");

    server.add_service(svc);
    server.run_forever();
}
