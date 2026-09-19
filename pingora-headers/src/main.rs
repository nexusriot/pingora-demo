//! pingora-headers
//!
//! A reverse proxy that:
//!   * Strips hop-by-hop / sensitive headers from the request
//!   * Injects X-Request-Id (echoed back on the response)
//!   * Adds permissive CORS headers on responses
//!   * Short-circuits OPTIONS preflight requests with a 204 (no upstream hit)
//!
//! Showcases `request_filter` (return Ok(true) to end the request early),
//! `upstream_request_filter`, and `response_filter`.
use async_trait::async_trait;
use http::StatusCode;
use pingora_core::{server::Server, upstreams::peer::HttpPeer, Result};
use pingora_http::ResponseHeader;
use pingora_proxy::{http_proxy_service, ProxyHttp, Session};

struct Headers;

struct Ctx {
    request_id: String,
}

fn gen_id() -> String {
    // Cheap unique-ish id: time-nanos in hex. Plenty for a demo.
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("{n:x}")
}

const CORS_ORIGIN: &str = "*";
const CORS_METHODS: &str = "GET, POST, PUT, DELETE, PATCH, OPTIONS";
const CORS_HEADERS: &str = "content-type, authorization, x-request-id";

#[async_trait]
impl ProxyHttp for Headers {
    type CTX = Ctx;
    fn new_ctx(&self) -> Ctx { Ctx { request_id: gen_id() } }

    /// Handle CORS preflight before we even open an upstream connection.
    async fn request_filter(&self, session: &mut Session, _ctx: &mut Ctx) -> Result<bool> {
        if session.req_header().method == http::Method::OPTIONS {
            let mut resp = ResponseHeader::build(StatusCode::NO_CONTENT, Some(4))?;
            resp.insert_header("access-control-allow-origin", CORS_ORIGIN)?;
            resp.insert_header("access-control-allow-methods", CORS_METHODS)?;
            resp.insert_header("access-control-allow-headers", CORS_HEADERS)?;
            resp.insert_header("access-control-max-age", "600")?;
            session.write_response_header(Box::new(resp), true).await?;
            return Ok(true); // request handled, do NOT proxy
        }
        Ok(false)
    }

    async fn upstream_peer(
        &self,
        _session: &mut Session,
        _ctx: &mut Ctx,
    ) -> Result<Box<HttpPeer>> {
        Ok(Box::new(HttpPeer::new(("127.0.0.1", 9020), false, String::new())))
    }

    /// Mutate the request headers being forwarded upstream.
    async fn upstream_request_filter(
        &self,
        _session: &mut Session,
        upstream_req: &mut pingora_http::RequestHeader,
        ctx: &mut Ctx,
    ) -> Result<()> {
        // Strip sensitive / hop-by-hop headers we don't want forwarded.
        for h in ["cookie", "authorization", "proxy-authorization"] {
            upstream_req.remove_header(h);
        }
        upstream_req.insert_header("x-request-id", &ctx.request_id)?;
        upstream_req.insert_header("x-forwarded-by", "pingora-headers")?;
        Ok(())
    }

    /// Mutate the response headers coming from upstream before they hit the client.
    async fn response_filter(
        &self,
        _session: &mut Session,
        upstream_resp: &mut ResponseHeader,
        ctx: &mut Ctx,
    ) -> Result<()> {
        upstream_resp.insert_header("access-control-allow-origin", CORS_ORIGIN)?;
        upstream_resp.insert_header("access-control-expose-headers", "x-request-id")?;
        upstream_resp.insert_header("x-request-id", &ctx.request_id)?;
        // Hide upstream identity.
        upstream_resp.remove_header("server");
        Ok(())
    }
}

fn main() -> Result<()> {
    env_logger::init();

    let mut server = Server::new(None)?;
    server.bootstrap();

    let mut svc = http_proxy_service(&server.configuration, Headers);
    svc.add_tcp("0.0.0.0:8084");

    server.add_service(svc);
    server.run_forever();
}
