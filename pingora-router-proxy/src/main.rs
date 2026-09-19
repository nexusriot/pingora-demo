//! pingora-router-proxy
//!
//! Path-based reverse proxy.
//!   /api/*    -> 127.0.0.1:9020   (strips the /api prefix before forwarding)
//!   /static/* -> 127.0.0.1:9021
//!   else      -> 127.0.0.1:9022   (default backend)
//!
//! Demonstrates:
//!   * `upstream_peer` picking different backends per request
//!   * `upstream_request_filter` to rewrite the URI path before it goes upstream
//!   * Stashing per-request state in `CTX`
use async_trait::async_trait;
use log::info;
use pingora_core::{server::Server, upstreams::peer::HttpPeer, Result};
use pingora_proxy::{http_proxy_service, ProxyHttp, Session};

#[derive(Default)]
struct Router;

#[derive(Default)]
struct Ctx {
    /// Path to send upstream, after any rewrite.
    rewritten_path: Option<String>,
}

fn pick(path: &str) -> (&'static str, u16, Option<String>) {
    if let Some(rest) = path.strip_prefix("/api") {
        // Strip the /api prefix; preserve "/" if nothing remains.
        let new_path = if rest.is_empty() { "/".to_string() } else { rest.to_string() };
        ("127.0.0.1", 9020, Some(new_path))
    } else if path.starts_with("/static") {
        ("127.0.0.1", 9021, None)
    } else {
        ("127.0.0.1", 9022, None)
    }
}

#[async_trait]
impl ProxyHttp for Router {
    type CTX = Ctx;
    fn new_ctx(&self) -> Ctx { Ctx::default() }

    async fn upstream_peer(
        &self,
        session: &mut Session,
        ctx: &mut Ctx,
    ) -> Result<Box<HttpPeer>> {
        let path = session.req_header().uri.path().to_string();
        let (host, port, rewrite) = pick(&path);
        ctx.rewritten_path = rewrite;

        info!("route {} -> {host}:{port} (rewrite={:?})", path, ctx.rewritten_path);
        Ok(Box::new(HttpPeer::new((host, port), false, String::new())))
    }

    /// Mutate the request right before it's sent to the upstream.
    async fn upstream_request_filter(
        &self,
        _session: &mut Session,
        upstream_req: &mut pingora_http::RequestHeader,
        ctx: &mut Ctx,
    ) -> Result<()> {
        if let Some(new_path) = ctx.rewritten_path.take() {
            // Rebuild the URI with the new path, preserving query if any.
            let q = upstream_req.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
            let new_uri: http::Uri = format!("{new_path}{q}").parse().unwrap();
            upstream_req.set_uri(new_uri);
        }
        // Identify ourselves upstream — handy in access logs.
        upstream_req.insert_header("x-forwarded-by", "pingora-router-proxy")?;
        Ok(())
    }
}

fn main() -> Result<()> {
    env_logger::init();

    let mut server = Server::new(None)?;
    server.bootstrap();

    let mut svc = http_proxy_service(&server.configuration, Router);
    svc.add_tcp("0.0.0.0:8083");

    server.add_service(svc);
    server.run_forever();
}
