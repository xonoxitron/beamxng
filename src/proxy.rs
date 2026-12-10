use bytes::{Buf, BufMut, Bytes, BytesMut};
use http::{
    header::{
        ACCEPT, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
        ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, ALLOW, CACHE_CONTROL,
        CONTENT_LENGTH, CONTENT_TYPE, PRAGMA, VARY,
    },
    HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode,
};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::body::{Body, Frame, SizeHint};
use std::borrow::Cow;
use std::cell::RefCell;
use std::convert::Infallible;
use std::ops::Deref;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

use crate::{
    cache::{CachedResponse, CoalesceRole, InFlightError, ResponseCache},
    config::Config,
    instance::{
        is_html_content_type, is_valid_searxng_json, parse_retry_after, read_body_capped,
        validate_json_first_chunk, write_json_escaped, CachedHealth, ExcludedSet, FailureKind,
        InstanceManager, SelectedInstance,
    },
};

pub const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024; // 10 MiB upstream body cap
pub const MAX_POST_BODY_BYTES: usize = 64 * 1024; // 64 KiB POST body cap
pub const MAX_QUERY_BYTES: usize = 8 * 1024; // 8 KiB query string cap
pub const MAX_QUERY_PARAMS: usize = 64;
const POST_BODY_READ_TIMEOUT: Duration = Duration::from_secs(10);

static HEADER_BEAMXNG_CACHE: HeaderName = HeaderName::from_static("x-beamxng-cache");
static HEADER_BEAMXNG_INSTANCE: HeaderName = HeaderName::from_static("x-beamxng-instance");

static ACCEPT_JSON: HeaderValue = HeaderValue::from_static("application/json");
static CT_JSON_UTF8: HeaderValue = HeaderValue::from_static("application/json; charset=utf-8");
static CT_JSON: HeaderValue = HeaderValue::from_static("application/json");
static CT_HTML_UTF8: HeaderValue = HeaderValue::from_static("text/html; charset=utf-8");
static CT_CSV_UTF8: HeaderValue = HeaderValue::from_static("text/csv; charset=utf-8");
static CT_RSS_UTF8: HeaderValue = HeaderValue::from_static("application/rss+xml; charset=utf-8");
static CT_PROMETHEUS: HeaderValue =
    HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8");

static CACHE_HIT: HeaderValue = HeaderValue::from_static("HIT");
static CACHE_MISS: HeaderValue = HeaderValue::from_static("MISS");
static CACHE_COALESCED: HeaderValue = HeaderValue::from_static("COALESCED");
static CACHE_BYPASS: HeaderValue = HeaderValue::from_static("BYPASS");

static CORS_METHODS: HeaderValue = HeaderValue::from_static("GET, HEAD, POST, OPTIONS");
static CORS_STAR: HeaderValue = HeaderValue::from_static("*");
static CORS_VARY: HeaderValue = HeaderValue::from_static(
    "origin, access-control-request-method, access-control-request-headers",
);

static ALLOW_GET_HEAD: HeaderValue = HeaderValue::from_static("GET, HEAD, OPTIONS");
static ALLOW_SEARCH: HeaderValue = HeaderValue::from_static("GET, HEAD, POST, OPTIONS");

// Pre-built static JSON error bodies (0 heap allocations on error paths)
static ERR_NOT_FOUND: &[u8] = br#"{"error":"not_found","message":"Endpoint not found"}"#;
static ERR_METHOD_NOT_ALLOWED: &[u8] =
    br#"{"error":"method_not_allowed","message":"HTTP method not allowed for this endpoint"}"#;
static ERR_PAYLOAD_TOO_LARGE: &[u8] =
    br#"{"error":"payload_too_large","message":"Request body exceeds maximum allowed size"}"#;
static ERR_INVALID_BODY: &[u8] =
    br#"{"error":"invalid_body","message":"Failed to read request body"}"#;
static ERR_POST_TIMEOUT: &[u8] =
    br#"{"error":"request_timeout","message":"Timed out reading request body"}"#;
static ERR_INVALID_ENCODING: &[u8] =
    br#"{"error":"invalid_encoding","message":"Request body must be valid UTF-8 form data"}"#;
static ERR_QUERY_TOO_LONG: &[u8] =
    br#"{"error":"query_too_long","message":"Search query exceeds maximum allowed length"}"#;
static ERR_SEARCH_TIMEOUT: &[u8] = br#"{"error":"search_timeout","message":"Search request timed out while waiting for in-flight query"}"#;
static ERR_TASK_ABORTED: &[u8] =
    br#"{"error":"search_failed","message":"Upstream search task aborted unexpectedly"}"#;

/// Lookup table for RFC 3986 unreserved characters (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`).
const UNRESERVED: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        table[i] = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        i += 1;
    }
    table
};

thread_local! {
    /// Reusable scratch buffer for canonicalizing queries with zero heap allocations on cache HITs.
    static QUERY_SCRATCH: RefCell<String> = RefCell::new(String::with_capacity(256));
}

/// Zero-allocation inline buffer chunk for `/health` responses (eliminates heap allocs and
/// cross-core `Bytes` refcount bouncing completely).
pub struct InlineChunk {
    buf: [u8; 104],
    pos: u8,
    len: u8,
}

impl Buf for InlineChunk {
    #[inline]
    fn remaining(&self) -> usize {
        (self.len - self.pos) as usize
    }

    #[inline]
    fn chunk(&self) -> &[u8] {
        &self.buf[self.pos as usize..self.len as usize]
    }

    #[inline]
    fn advance(&mut self, cnt: usize) {
        self.pos = self.pos.saturating_add(cnt as u8).min(self.len);
    }
}

pub enum RespChunk {
    Inline(InlineChunk),
    Bytes(Bytes),
}

impl Buf for RespChunk {
    #[inline]
    fn remaining(&self) -> usize {
        match self {
            Self::Inline(c) => c.remaining(),
            Self::Bytes(b) => b.remaining(),
        }
    }

    #[inline]
    fn chunk(&self) -> &[u8] {
        match self {
            Self::Inline(c) => c.chunk(),
            Self::Bytes(b) => b.chunk(),
        }
    }

    #[inline]
    fn advance(&mut self, cnt: usize) {
        match self {
            Self::Inline(c) => c.advance(cnt),
            Self::Bytes(b) => b.advance(cnt),
        }
    }
}

/// Custom zero-overhead HTTP response body supporting empty, inline stack-sized (`/health`),
/// static, and zero-copy `Bytes` payloads without `UnsyncBoxBody` boxing.
pub enum RespBody {
    Empty,
    Inline(Option<InlineChunk>),
    Bytes(Option<Bytes>),
}

impl RespBody {
    #[inline]
    pub fn empty() -> Self {
        Self::Empty
    }

    #[inline]
    pub fn from_health(snap: CachedHealth) -> Self {
        Self::Inline(Some(InlineChunk {
            buf: snap.buf,
            pos: 0,
            len: snap.len,
        }))
    }

    #[inline]
    pub fn from_bytes(b: Bytes) -> Self {
        if b.is_empty() {
            Self::Empty
        } else {
            Self::Bytes(Some(b))
        }
    }

    #[inline]
    pub fn from_static(s: &'static [u8]) -> Self {
        if s.is_empty() {
            Self::Empty
        } else {
            Self::Bytes(Some(Bytes::from_static(s)))
        }
    }

    #[inline]
    pub fn exact_len(&self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Inline(Some(c)) => c.remaining() as u64,
            Self::Inline(None) => 0,
            Self::Bytes(Some(b)) => b.len() as u64,
            Self::Bytes(None) => 0,
        }
    }
}

impl Body for RespBody {
    type Data = RespChunk;
    type Error = Infallible;

    #[inline]
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match &mut *self {
            Self::Empty => Poll::Ready(None),
            Self::Inline(slot) => match slot.take() {
                Some(c) if c.remaining() > 0 => {
                    Poll::Ready(Some(Ok(Frame::data(RespChunk::Inline(c)))))
                }
                _ => Poll::Ready(None),
            },
            Self::Bytes(slot) => match slot.take() {
                Some(b) if !b.is_empty() => Poll::Ready(Some(Ok(Frame::data(RespChunk::Bytes(b))))),
                _ => Poll::Ready(None),
            },
        }
    }

    #[inline]
    fn is_end_stream(&self) -> bool {
        self.exact_len() == 0
    }

    #[inline]
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.exact_len())
    }
}

/// Consolidated immutable application state. Production `main()` uses `Static(&'static ...)` for
/// **0 atomic refcount operations per HTTP request**; tests use `Shared(Arc<...>)` with 0 leaks.
pub struct AppStateInner {
    pub manager: InstanceManager,
    pub cache: Arc<ResponseCache>,
    pub config: Config,
    pub client: reqwest::Client,
    pub cors_origin: Option<HeaderValue>,
}

#[derive(Clone)]
pub struct AppState(AppStateRef);

#[derive(Clone)]
enum AppStateRef {
    Static(&'static AppStateInner),
    Shared(Arc<AppStateInner>),
}

impl AppState {
    pub fn from_shared(inner: AppStateInner) -> Self {
        Self(AppStateRef::Shared(Arc::new(inner)))
    }

    pub fn from_static(inner: &'static AppStateInner) -> Self {
        Self(AppStateRef::Static(inner))
    }
}

impl Deref for AppState {
    type Target = AppStateInner;

    #[inline]
    fn deref(&self) -> &Self::Target {
        match &self.0 {
            AppStateRef::Static(r) => r,
            AppStateRef::Shared(arc) => arc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchFormat {
    Json,
    Html,
    Csv,
    Rss,
    Other,
}

impl SearchFormat {
    #[inline]
    fn from_lower(s: &str) -> Self {
        match s {
            "json" => Self::Json,
            "html" => Self::Html,
            "csv" => Self::Csv,
            "rss" => Self::Rss,
            _ => Self::Other,
        }
    }

    #[inline]
    fn wants_json(self) -> bool {
        self == Self::Json
    }

    #[inline]
    fn default_content_type(self) -> HeaderValue {
        match self {
            Self::Json => CT_JSON_UTF8.clone(),
            Self::Csv => CT_CSV_UTF8.clone(),
            Self::Rss => CT_RSS_UTF8.clone(),
            Self::Html | Self::Other => CT_HTML_UTF8.clone(),
        }
    }
}

struct ParsedSearchQuery {
    canonical_query: Arc<str>,
    format: SearchFormat,
}

enum QueryError {
    BadRequest(&'static str),
    UriTooLong,
}

enum SearchError {
    Client {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
    Unavailable(String),
}

enum UpstreamOutcome {
    Ok(CachedResponse),
    Retryable(&'static str),
    ClientError(StatusCode),
}

/// Top-level zero-overhead HTTP router dispatching BeamXNG's 4 endpoints (`GET`/`HEAD`/`POST`)
/// plus `OPTIONS` CORS preflight directly on Hyper 1.x.
pub async fn handle_request<B>(state: &AppState, req: Request<B>) -> Response<RespBody>
where
    B: hyper::body::Body<Data = Bytes> + Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + Send + Sync,
{
    let method = req.method();
    if method == Method::OPTIONS && state.cors_origin.is_some() {
        return cors_preflight_response(state);
    }

    let is_head = method == Method::HEAD;
    let path = req.uri().path();
    let mut resp = match (method, path) {
        (&Method::GET | &Method::HEAD, "/health") => health_handler(state),
        (&Method::GET | &Method::HEAD, "/instances") => instances_handler(state),
        (&Method::GET | &Method::HEAD, "/metrics") => metrics_handler(state),
        (&Method::GET | &Method::HEAD, "/search") => {
            let raw = req.uri().query().unwrap_or("");
            handle_search(state, req.headers(), raw).await
        }
        (&Method::POST, "/search") => search_post_handler(state, req).await,
        (_, "/health" | "/instances" | "/metrics") => {
            let mut r = static_json_error(StatusCode::METHOD_NOT_ALLOWED, ERR_METHOD_NOT_ALLOWED);
            r.headers_mut().insert(ALLOW, ALLOW_GET_HEAD.clone());
            r
        }
        (_, "/search") => {
            let mut r = static_json_error(StatusCode::METHOD_NOT_ALLOWED, ERR_METHOD_NOT_ALLOWED);
            r.headers_mut().insert(ALLOW, ALLOW_SEARCH.clone());
            r
        }
        _ => static_json_error(StatusCode::NOT_FOUND, ERR_NOT_FOUND),
    };

    if is_head {
        let len = resp.body().exact_len();
        let mut num = itoa::Buffer::new();
        if let Ok(val) = HeaderValue::from_str(num.format(len)) {
            resp.headers_mut().insert(CONTENT_LENGTH, val);
        }
        *resp.body_mut() = RespBody::empty();
    }

    apply_cors_headers(state, resp.headers_mut(), false);
    resp
}

#[inline]
fn cors_preflight_response(state: &AppState) -> Response<RespBody> {
    let mut resp = Response::new(RespBody::empty());
    *resp.status_mut() = StatusCode::OK;
    apply_cors_headers(state, resp.headers_mut(), true);
    resp
}

#[inline]
fn apply_cors_headers(state: &AppState, headers: &mut HeaderMap, is_preflight: bool) {
    let Some(ref origin) = state.cors_origin else {
        return;
    };
    headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    headers.insert(ACCESS_CONTROL_EXPOSE_HEADERS, CORS_STAR.clone());
    headers.insert(VARY, CORS_VARY.clone());
    if is_preflight {
        headers.insert(ACCESS_CONTROL_ALLOW_METHODS, CORS_METHODS.clone());
        headers.insert(ACCESS_CONTROL_ALLOW_HEADERS, CORS_STAR.clone());
    }
}

/// Lock-free, **zero-heap-allocation**, **zero-global-atomic** `/health` endpoint.
#[inline]
fn health_handler(state: &AppState) -> Response<RespBody> {
    let snap = state.manager.load_pool().health_snapshot();
    let mut resp = Response::new(RespBody::from_health(snap));
    resp.headers_mut().insert(CONTENT_TYPE, CT_JSON.clone());
    resp
}

/// Lock-free, RCU-cached `/instances` endpoint sorted fastest-first.
#[inline]
fn instances_handler(state: &AppState) -> Response<RespBody> {
    let body = state.manager.load_pool().instances_json_bytes();
    let mut resp = Response::new(RespBody::from_bytes(body));
    resp.headers_mut().insert(CONTENT_TYPE, CT_JSON.clone());
    resp
}

/// Lightweight Prometheus-compatible `/metrics` endpoint summing per-thread striped counters.
fn metrics_handler(state: &AppState) -> Response<RespBody> {
    let health = state.manager.load_pool().health_snapshot();
    let m = state.manager.metrics.snapshot();
    let mut buf = BytesMut::with_capacity(1024);
    let mut num = itoa::Buffer::new();

    write_metric(
        &mut buf,
        &mut num,
        "beamxng_requests_total",
        "counter",
        m.requests_total,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_requests_failed_total",
        "counter",
        m.requests_failed,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_cache_hits_total",
        "counter",
        m.cache_hits,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_cache_misses_total",
        "counter",
        m.cache_misses,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_requests_coalesced_total",
        "counter",
        m.requests_coalesced,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_upstream_retries_total",
        "counter",
        m.upstream_retries,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_hedges_triggered_total",
        "counter",
        m.hedges_triggered,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_health_checks_total",
        "counter",
        m.health_checks_run,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_instances_total",
        "gauge",
        health.total as u64,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_instances_healthy",
        "gauge",
        health.healthy as u64,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_cache_entries",
        "gauge",
        state.cache.entry_count() as u64,
    );
    write_metric(
        &mut buf,
        &mut num,
        "beamxng_cache_bytes",
        "gauge",
        state.cache.used_bytes() as u64,
    );

    let mut resp = Response::new(RespBody::from_bytes(buf.freeze()));
    resp.headers_mut()
        .insert(CONTENT_TYPE, CT_PROMETHEUS.clone());
    resp
}

fn write_metric(buf: &mut BytesMut, num: &mut itoa::Buffer, name: &str, kind: &str, val: u64) {
    buf.put_slice(b"# TYPE ");
    buf.put_slice(name.as_bytes());
    buf.put_u8(b' ');
    buf.put_slice(kind.as_bytes());
    buf.put_u8(b'\n');
    buf.put_slice(name.as_bytes());
    buf.put_u8(b' ');
    buf.put_slice(num.format(val).as_bytes());
    buf.put_u8(b'\n');
}

/// Handles `POST /search` streaming the body through a strict 64 KiB `Limited` cap and a 10s
/// read timeout (Slowloris defense), distinguishing `413` limit errors from `400` stream errors.
async fn search_post_handler<B>(state: &AppState, req: Request<B>) -> Response<RespBody>
where
    B: hyper::body::Body<Data = Bytes> + Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>> + Send + Sync,
{
    let (parts, body) = req.into_parts();

    let collected = match tokio::time::timeout(
        POST_BODY_READ_TIMEOUT,
        Limited::new(body, MAX_POST_BODY_BYTES).collect(),
    )
    .await
    {
        Ok(Ok(c)) => c.to_bytes(),
        Ok(Err(err)) => {
            state.manager.metrics.inc_requests_total();
            state.manager.metrics.inc_requests_failed();
            if err.downcast_ref::<LengthLimitError>().is_some() {
                return static_json_error(StatusCode::PAYLOAD_TOO_LARGE, ERR_PAYLOAD_TOO_LARGE);
            }
            return static_json_error(StatusCode::BAD_REQUEST, ERR_INVALID_BODY);
        }
        Err(_) => {
            state.manager.metrics.inc_requests_total();
            state.manager.metrics.inc_requests_failed();
            return static_json_error(StatusCode::REQUEST_TIMEOUT, ERR_POST_TIMEOUT);
        }
    };

    let body_str = match std::str::from_utf8(&collected) {
        Ok(s) => s,
        Err(_) => {
            state.manager.metrics.inc_requests_total();
            state.manager.metrics.inc_requests_failed();
            return static_json_error(StatusCode::BAD_REQUEST, ERR_INVALID_ENCODING);
        }
    };

    match (parts.uri.query(), body_str.is_empty()) {
        (Some(q), false) if !q.is_empty() => {
            if q.len().saturating_add(1).saturating_add(body_str.len()) > MAX_QUERY_BYTES {
                state.manager.metrics.inc_requests_total();
                state.manager.metrics.inc_requests_failed();
                return static_json_error(StatusCode::URI_TOO_LONG, ERR_QUERY_TOO_LONG);
            }
            let mut combined = String::with_capacity(q.len() + 1 + body_str.len());
            combined.push_str(q);
            combined.push('&');
            combined.push_str(body_str);
            handle_search(state, &parts.headers, &combined).await
        }
        (Some(q), true) => handle_search(state, &parts.headers, q).await,
        (_, false) => handle_search(state, &parts.headers, body_str).await,
        (None, true) => handle_search(state, &parts.headers, "").await,
    }
}

async fn handle_search(
    state: &AppState,
    headers: &HeaderMap,
    raw_params: &str,
) -> Response<RespBody> {
    state.manager.metrics.inc_requests_total();

    let bypass_cache = should_bypass_cache(headers);

    enum FastResult {
        Hit(CachedResponse),
        Miss(ParsedSearchQuery),
        Invalid(QueryError),
    }

    let fast = if raw_params.len() > MAX_QUERY_BYTES {
        FastResult::Invalid(QueryError::UriTooLong)
    } else if let Some(clean_raw) = fast_already_canonical_json(raw_params) {
        // Ultra-fast path: `format=json&q=<clean>` -> 0 scratch writes, 0 heap allocs on cache HIT!
        if !bypass_cache {
            if let Some(cached) = state.cache.get(clean_raw) {
                FastResult::Hit(cached)
            } else {
                FastResult::Miss(ParsedSearchQuery {
                    canonical_query: Arc::from(clean_raw),
                    format: SearchFormat::Json,
                })
            }
        } else {
            FastResult::Miss(ParsedSearchQuery {
                canonical_query: Arc::from(clean_raw),
                format: SearchFormat::Json,
            })
        }
    } else {
        QUERY_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            scratch.clear();
            let fmt = match canonicalize_into(raw_params, &mut scratch) {
                Ok(f) => f,
                Err(e) => {
                    shrink_scratch_if_bloated(&mut scratch);
                    return FastResult::Invalid(e);
                }
            };
            let res = if !bypass_cache {
                if let Some(cached) = state.cache.get(&scratch) {
                    FastResult::Hit(cached)
                } else {
                    FastResult::Miss(ParsedSearchQuery {
                        canonical_query: Arc::from(scratch.as_str()),
                        format: fmt,
                    })
                }
            } else {
                FastResult::Miss(ParsedSearchQuery {
                    canonical_query: Arc::from(scratch.as_str()),
                    format: fmt,
                })
            };
            shrink_scratch_if_bloated(&mut scratch);
            res
        })
    };

    let parsed = match fast {
        FastResult::Hit(cached) => {
            state.manager.metrics.inc_cache_hits();
            return build_proxy_response(cached, &CACHE_HIT);
        }
        FastResult::Invalid(QueryError::BadRequest(msg)) => {
            state.manager.metrics.inc_requests_failed();
            return json_error(StatusCode::BAD_REQUEST, "invalid_query", msg);
        }
        FastResult::Invalid(QueryError::UriTooLong) => {
            state.manager.metrics.inc_requests_failed();
            return static_json_error(StatusCode::URI_TOO_LONG, ERR_QUERY_TOO_LONG);
        }
        FastResult::Miss(parsed) => parsed,
    };

    let request_start = Instant::now();
    let caller_deadline = request_start.checked_add(state.config.request_timeout);

    // Coalesce concurrent identical uncached queries unless caller explicitly bypassed cache.
    if !bypass_cache && state.cache.is_enabled() {
        let mut counted_miss = false;
        loop {
            match state.cache.acquire_flight(parsed.canonical_query.clone()) {
                CoalesceRole::Hit(cached) => {
                    state.manager.metrics.inc_cache_hits();
                    return build_proxy_response(cached, &CACHE_HIT);
                }
                CoalesceRole::Leader(leader) => {
                    if !counted_miss {
                        state.manager.metrics.inc_cache_misses();
                    }
                    // Detach shared upstream fetch so Client #1 disconnecting doesn't cancel the
                    // fetch for waiting followers or unleash a thundering herd.
                    let state_bg = state.clone();
                    let parsed_bg = ParsedSearchQuery {
                        canonical_query: parsed.canonical_query.clone(),
                        format: parsed.format,
                    };
                    let handle = tokio::spawn(async move {
                        let res =
                            execute_search_with_failover(&state_bg, &parsed_bg, Instant::now())
                                .await;
                        match &res {
                            Ok(resp) => leader.complete_ok(resp.clone()),
                            Err(SearchError::Unavailable(msg)) => {
                                leader.complete_err(InFlightError {
                                    status: StatusCode::SERVICE_UNAVAILABLE,
                                    code: "search_failed",
                                    message: Arc::from(msg.as_str()),
                                });
                            }
                            Err(SearchError::Client {
                                status,
                                code,
                                message,
                            }) => {
                                leader.complete_err(InFlightError {
                                    status: *status,
                                    code,
                                    message: Arc::from(message.as_str()),
                                });
                            }
                        }
                        res
                    });

                    return match handle.await {
                        Ok(Ok(resp)) => build_proxy_response(resp, &CACHE_MISS),
                        Ok(Err(err)) => error_to_response(state, err),
                        Err(_) => {
                            state.manager.metrics.inc_requests_failed();
                            static_json_error(StatusCode::INTERNAL_SERVER_ERROR, ERR_TASK_ABORTED)
                        }
                    };
                }
                CoalesceRole::Follower(mut rx) => {
                    if !counted_miss {
                        state.manager.metrics.inc_cache_misses();
                        counted_miss = true;
                    }
                    let remaining = caller_deadline
                        .map(|d| d.saturating_duration_since(Instant::now()))
                        .unwrap_or(state.config.request_timeout);
                    if remaining.is_zero() {
                        state.manager.metrics.inc_requests_failed();
                        return static_json_error(StatusCode::GATEWAY_TIMEOUT, ERR_SEARCH_TIMEOUT);
                    }

                    match tokio::time::timeout(remaining, rx.wait_for(|v| v.is_some())).await {
                        Ok(Ok(guard)) => match guard.as_ref() {
                            Some(Ok(resp)) => {
                                state.manager.metrics.inc_requests_coalesced();
                                return build_proxy_response(resp.clone(), &CACHE_COALESCED);
                            }
                            Some(Err(err)) => {
                                state.manager.metrics.inc_requests_failed();
                                return json_error(err.status, err.code, &err.message);
                            }
                            None => {}
                        },
                        Ok(Err(_)) => {
                            // Leader dropped unexpectedly; loop back so only ONE survivor leads.
                            debug!("Coalesce leader dropped; re-acquiring flight");
                            continue;
                        }
                        Err(_) => {
                            state.manager.metrics.inc_requests_failed();
                            return static_json_error(
                                StatusCode::GATEWAY_TIMEOUT,
                                ERR_SEARCH_TIMEOUT,
                            );
                        }
                    }
                }
            }
        }
    }

    state.manager.metrics.inc_cache_misses();
    match execute_search_with_failover(state, &parsed, request_start).await {
        Ok(resp) => {
            if !bypass_cache {
                state
                    .cache
                    .insert(parsed.canonical_query.clone(), resp.clone());
            }
            build_proxy_response(
                resp,
                if bypass_cache {
                    &CACHE_BYPASS
                } else {
                    &CACHE_MISS
                },
            )
        }
        Err(err) => error_to_response(state, err),
    }
}

#[inline]
fn client_error(status: StatusCode) -> SearchError {
    SearchError::Client {
        status,
        code: if status == StatusCode::URI_TOO_LONG {
            "query_too_long"
        } else {
            "invalid_query"
        },
        message: format!("Upstream rejected search parameters with status {}", status),
    }
}

fn error_to_response(state: &AppState, err: SearchError) -> Response<RespBody> {
    state.manager.metrics.inc_requests_failed();
    match err {
        SearchError::Client {
            status,
            code,
            message,
        } => json_error(status, code, &message),
        SearchError::Unavailable(msg) => {
            json_error(StatusCode::SERVICE_UNAVAILABLE, "search_failed", &msg)
        }
    }
}

async fn execute_search_with_failover(
    state: &AppState,
    parsed: &ParsedSearchQuery,
    start_time: Instant,
) -> Result<CachedResponse, SearchError> {
    let deadline = start_time.checked_add(state.config.request_timeout);
    let max_retries = state.config.max_retries.max(1);

    // Pin the pool snapshot once for this request so retry/hedge exclusion indices never drift
    // even if a background discovery refresh swaps `InstanceManager::pool` mid-request.
    let pool = state.manager.pool_snapshot();
    let mut excluded = ExcludedSet::default();
    let mut attempts_made = 0usize;

    while attempts_made < max_retries {
        let now = if attempts_made == 0 {
            start_time
        } else {
            Instant::now()
        };
        let remaining_budget = match deadline {
            Some(d) => {
                if now >= d {
                    break;
                }
                d.saturating_duration_since(now)
            }
            None => state.config.request_timeout,
        };
        let attempt_timeout = state.config.attempt_timeout.min(remaining_budget);
        if attempt_timeout.is_zero() {
            break;
        }

        let Some(selected) = state.manager.select_from_pool(
            &pool,
            state.config.strategy,
            &excluded,
            parsed.format.wants_json(),
        ) else {
            break;
        };

        excluded.insert(selected.index());
        attempts_made += 1;

        if attempts_made > 1 {
            state.manager.metrics.inc_upstream_retries();
        }

        // Optional speculative hedging on the first attempt when budget permits a 2nd attempt.
        if attempts_made == 1 && attempts_made < max_retries {
            if let Some(hedge_delay) = state.config.hedge_delay {
                if hedge_delay < attempt_timeout {
                    match try_hedged_attempt(
                        state,
                        &pool,
                        selected,
                        parsed,
                        now,
                        attempt_timeout,
                        hedge_delay,
                        &mut excluded,
                        &mut attempts_made,
                    )
                    .await
                    {
                        Ok(resp) => return Ok(resp),
                        Err(Some(err)) => return Err(err),
                        Err(None) => continue,
                    }
                }
            }
        }

        let selected_url = selected.url().clone();
        match send_upstream_request(state, selected, parsed, now, attempt_timeout).await {
            UpstreamOutcome::Ok(resp) => {
                debug!(
                    attempt = attempts_made,
                    instance = %selected_url,
                    "Search succeeded"
                );
                return Ok(resp);
            }
            UpstreamOutcome::ClientError(status) => return Err(client_error(status)),
            UpstreamOutcome::Retryable(err) => {
                debug!(
                    attempt = attempts_made,
                    instance = %selected_url,
                    error = %err,
                    "Search attempt failed"
                );
            }
        }
    }

    if attempts_made == 0 {
        Err(SearchError::Unavailable(
            "No healthy instances available.".to_string(),
        ))
    } else {
        Err(SearchError::Unavailable(format!(
            "All {} attempts failed. No healthy instances available.",
            attempts_made
        )))
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_hedged_attempt(
    state: &AppState,
    pool: &Arc<crate::instance::InstancePool>,
    primary: SelectedInstance,
    parsed: &ParsedSearchQuery,
    attempt_start: Instant,
    attempt_timeout: Duration,
    hedge_delay: Duration,
    excluded: &mut ExcludedSet,
    attempts_made: &mut usize,
) -> Result<CachedResponse, Option<SearchError>> {
    let primary_entry = Arc::clone(primary.entry_arc());
    let primary_pool = Arc::clone(primary.pool_arc());
    let primary_fut = send_upstream_request(state, primary, parsed, attempt_start, attempt_timeout);
    tokio::pin!(primary_fut);

    tokio::select! {
        res = &mut primary_fut => {
            return match res {
                UpstreamOutcome::Ok(resp) => Ok(resp),
                UpstreamOutcome::ClientError(status) => Err(Some(client_error(status))),
                UpstreamOutcome::Retryable(_) => Err(None),
            };
        }
        _ = tokio::time::sleep(hedge_delay) => {}
    }

    let elapsed_so_far = attempt_start.elapsed();
    let remaining = attempt_timeout.saturating_sub(elapsed_so_far);
    if remaining < Duration::from_millis(50) {
        return match primary_fut.await {
            UpstreamOutcome::Ok(resp) => Ok(resp),
            UpstreamOutcome::ClientError(status) => Err(Some(client_error(status))),
            UpstreamOutcome::Retryable(_) => Err(None),
        };
    }

    let Some(secondary) = state.manager.select_from_pool(
        pool,
        state.config.strategy,
        excluded,
        parsed.format.wants_json(),
    ) else {
        return match primary_fut.await {
            UpstreamOutcome::Ok(resp) => Ok(resp),
            UpstreamOutcome::ClientError(status) => Err(Some(client_error(status))),
            UpstreamOutcome::Retryable(_) => Err(None),
        };
    };

    excluded.insert(secondary.index());
    *attempts_made += 1;
    state.manager.metrics.inc_hedges_triggered();

    let secondary_start = Instant::now();
    let secondary_fut = send_upstream_request(state, secondary, parsed, secondary_start, remaining);
    tokio::pin!(secondary_fut);

    enum Winner {
        Primary(UpstreamOutcome),
        Secondary(UpstreamOutcome),
    }

    let first = tokio::select! {
        res = &mut primary_fut => Winner::Primary(res),
        res = &mut secondary_fut => Winner::Secondary(res),
    };

    match first {
        Winner::Primary(UpstreamOutcome::Ok(resp)) => Ok(resp),
        Winner::Secondary(UpstreamOutcome::Ok(resp)) => {
            state
                .manager
                .penalize_latency(&primary_entry, &primary_pool, attempt_start.elapsed());
            Ok(resp)
        }
        Winner::Primary(UpstreamOutcome::ClientError(status))
        | Winner::Secondary(UpstreamOutcome::ClientError(status)) => {
            Err(Some(client_error(status)))
        }
        Winner::Primary(UpstreamOutcome::Retryable(_)) => match secondary_fut.await {
            UpstreamOutcome::Ok(resp) => Ok(resp),
            UpstreamOutcome::ClientError(status) => Err(Some(client_error(status))),
            UpstreamOutcome::Retryable(_) => Err(None),
        },
        Winner::Secondary(UpstreamOutcome::Retryable(_)) => match primary_fut.await {
            UpstreamOutcome::Ok(resp) => Ok(resp),
            UpstreamOutcome::ClientError(status) => Err(Some(client_error(status))),
            UpstreamOutcome::Retryable(_) => Err(None),
        },
    }
}

async fn send_upstream_request(
    state: &AppState,
    selected: SelectedInstance,
    parsed: &ParsedSearchQuery,
    start: Instant,
    timeout: Duration,
) -> UpstreamOutcome {
    let url = selected.build_search_url(&parsed.canonical_query);
    let mut req = state.client.get(url);
    if parsed.format.wants_json() {
        req = req.header(ACCEPT, ACCEPT_JSON.clone());
    }

    let wants_json = parsed.format.wants_json();
    let result = tokio::time::timeout(timeout, async {
        let response = req.send().await.map_err(|_| FailureKind::Transient)?;
        let status = response.status();

        // Client parameter errors must NEVER penalize healthy upstream instances.
        if status == StatusCode::BAD_REQUEST || status == StatusCode::URI_TOO_LONG {
            return Ok(Err(status));
        }

        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = parse_retry_after(response.headers());
            return Err(FailureKind::RateLimited { retry_after });
        }

        if wants_json
            && (status == StatusCode::FORBIDDEN
                || status == StatusCode::ACCEPTED
                || status == StatusCode::IM_A_TEAPOT)
        {
            return Err(FailureKind::JsonUnsupported);
        }

        // Require exact 200 OK (rejects 202 challenges, 204 empty, 3xx redirects, 4xx/5xx).
        if status != StatusCode::OK {
            return Err(FailureKind::Transient);
        }

        if wants_json && is_html_content_type(response.headers()) {
            return Err(FailureKind::JsonUnsupported);
        }

        let upstream_ct = intern_content_type(response.headers().get(CONTENT_TYPE), parsed.format);

        let body = read_body_capped(
            response,
            MAX_RESPONSE_BYTES,
            if wants_json {
                Some(validate_json_first_chunk)
            } else {
                None
            },
        )
        .await?;

        if wants_json && !is_valid_searxng_json(&body) {
            return Err(FailureKind::JsonUnsupported);
        }

        Ok(Ok((body, upstream_ct)))
    })
    .await;

    match result {
        Ok(Ok(Ok((body, content_type)))) => {
            let elapsed = start.elapsed();
            state.manager.record_success(&selected, elapsed, wants_json);
            UpstreamOutcome::Ok(CachedResponse {
                body,
                content_type,
                instance_header: selected.url_header().clone(),
            })
        }
        Ok(Ok(Err(status))) => UpstreamOutcome::ClientError(status),
        Ok(Err(kind)) => {
            state.manager.record_failure(&selected, kind);
            UpstreamOutcome::Retryable(match kind {
                FailureKind::RateLimited { .. } => "rate_limited",
                FailureKind::JsonUnsupported => "json_unsupported",
                FailureKind::Transient => "upstream_error",
            })
        }
        Err(_) => {
            state
                .manager
                .record_failure(&selected, FailureKind::Transient);
            warn!(instance = %selected.url(), "Upstream request timed out");
            UpstreamOutcome::Retryable("timeout")
        }
    }
}

/// Interns common upstream `Content-Type` headers to static `HeaderValue`s (0 heap allocs on MISS,
/// 0 atomic refcount increments on HIT) and forces safe `application/json; charset=utf-8` when
/// `wants_json == true`.
#[inline]
fn intern_content_type(raw: Option<&HeaderValue>, format: SearchFormat) -> HeaderValue {
    if format.wants_json() {
        return CT_JSON_UTF8.clone();
    }
    let Some(val) = raw else {
        return format.default_content_type();
    };
    let bytes = val.as_bytes();
    if bytes.eq_ignore_ascii_case(b"text/html; charset=utf-8")
        || bytes.eq_ignore_ascii_case(b"text/html;charset=utf-8")
    {
        CT_HTML_UTF8.clone()
    } else if bytes.eq_ignore_ascii_case(b"text/csv; charset=utf-8")
        || bytes.eq_ignore_ascii_case(b"text/csv")
    {
        CT_CSV_UTF8.clone()
    } else if bytes.eq_ignore_ascii_case(b"application/rss+xml; charset=utf-8")
        || bytes.eq_ignore_ascii_case(b"application/rss+xml")
    {
        CT_RSS_UTF8.clone()
    } else if bytes.eq_ignore_ascii_case(b"application/json; charset=utf-8") {
        CT_JSON_UTF8.clone()
    } else if bytes.eq_ignore_ascii_case(b"application/json") {
        CT_JSON.clone()
    } else {
        val.clone()
    }
}

#[inline]
fn build_proxy_response(resp: CachedResponse, cache_status: &HeaderValue) -> Response<RespBody> {
    let mut http_resp = Response::new(RespBody::from_bytes(resp.body));
    let headers = http_resp.headers_mut();
    headers.insert(CONTENT_TYPE, resp.content_type);
    headers.insert(HEADER_BEAMXNG_CACHE.clone(), cache_status.clone());
    headers.insert(HEADER_BEAMXNG_INSTANCE.clone(), resp.instance_header);
    http_resp
}

#[inline]
fn static_json_error(status: StatusCode, body: &'static [u8]) -> Response<RespBody> {
    let mut resp = Response::new(RespBody::from_static(body));
    *resp.status_mut() = status;
    resp.headers_mut().insert(CONTENT_TYPE, CT_JSON.clone());
    resp
}

fn json_error(status: StatusCode, error: &'static str, message: &str) -> Response<RespBody> {
    let mut buf = BytesMut::with_capacity(error.len() + message.len() + 32);
    buf.put_slice(b"{\"error\":\"");
    buf.put_slice(error.as_bytes());
    buf.put_slice(b"\",\"message\":\"");
    write_json_escaped(&mut buf, message);
    buf.put_slice(b"\"}");

    let mut resp = Response::new(RespBody::from_bytes(buf.freeze()));
    *resp.status_mut() = status;
    resp.headers_mut().insert(CONTENT_TYPE, CT_JSON.clone());
    resp
}

/// Zero-allocation RFC 9110 `Cache-Control` / `Pragma` bypass check across all header lines.
#[inline]
fn should_bypass_cache(headers: &HeaderMap) -> bool {
    for val in headers.get_all(CACHE_CONTROL) {
        if let Ok(s) = val.to_str() {
            for directive in s.split(',') {
                let d = directive.trim();
                if d.eq_ignore_ascii_case("no-cache")
                    || d.eq_ignore_ascii_case("no-store")
                    || d.eq_ignore_ascii_case("max-age=0")
                {
                    return true;
                }
            }
        }
    }
    for val in headers.get_all(PRAGMA) {
        if let Ok(s) = val.to_str() {
            if s.split(',')
                .any(|d| d.trim().eq_ignore_ascii_case("no-cache"))
            {
                return true;
            }
        }
    }
    false
}

#[inline]
fn shrink_scratch_if_bloated(scratch: &mut String) {
    if scratch.capacity() > 4096 {
        scratch.clear();
        scratch.shrink_to(256);
    }
}

/// Ultra-fast check for already-canonical `format=json&q=<clean_unreserved>` queries so cache HITs
/// bypass parsing, sorting, and scratch-buffer writes entirely.
#[inline]
fn fast_already_canonical_json(raw: &str) -> Option<&str> {
    let q_val = raw.strip_prefix("format=json&q=")?;
    if !q_val.is_empty() && q_val.bytes().all(|b| UNRESERVED[b as usize]) {
        Some(raw)
    } else {
        None
    }
}

/// Zero-allocation stack-backed query canonicalizer (falls back to heap `Vec` only when > 12 params).
/// Deduplicates & normalizes `format` (lowercase, last non-empty wins) and `q` (last non-empty wins),
/// skips empty keys, enforces param/length limits, and writes a sorted canonical query into `out`.
fn canonicalize_into(raw: &str, out: &mut String) -> Result<SearchFormat, QueryError> {
    if raw.len() > MAX_QUERY_BYTES {
        return Err(QueryError::UriTooLong);
    }

    // Fast path for the #1 real-world pattern: `q=<clean>` or `q=<clean>&format=json`
    if let Some(q_val) = raw
        .strip_prefix("q=")
        .and_then(|rest| rest.strip_suffix("&format=json").or(Some(rest)))
    {
        if !q_val.is_empty() && q_val.bytes().all(|b| UNRESERVED[b as usize]) {
            out.reserve(14 + q_val.len());
            out.push_str("format=json&q=");
            out.push_str(q_val);
            return Ok(SearchFormat::Json);
        }
    }

    let mut stack: [(Cow<'_, str>, Cow<'_, str>); 12] =
        [const { (Cow::Borrowed(""), Cow::Borrowed("")) }; 12];
    let mut stack_len = 0usize;
    let mut overflow: Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> = None;
    let mut q_value: Option<Cow<'_, str>> = None;
    let mut format_cow: Option<(Cow<'static, str>, SearchFormat)> = None;
    let mut param_count = 0usize;

    for part in raw.split('&') {
        if part.is_empty() {
            continue;
        }
        param_count += 1;
        if param_count > MAX_QUERY_PARAMS {
            return Err(QueryError::BadRequest("Too many query parameters"));
        }

        let (k_raw, v_raw) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        let key = percent_decode_cow(k_raw);
        if key.is_empty() {
            continue;
        }
        let value = percent_decode_cow(v_raw);

        if key.as_ref() == "q" {
            if !value.trim().is_empty() {
                q_value = Some(value);
            }
        } else if key.as_ref() == "format" {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                format_cow = Some(normalize_format_cow(trimmed));
            }
        } else {
            push_pair(&mut stack, &mut stack_len, &mut overflow, (key, value));
        }
    }

    let Some(q_val) = q_value else {
        return Err(QueryError::BadRequest("Query parameter 'q' is required"));
    };

    let (fmt_str, fmt_enum) = format_cow.unwrap_or((Cow::Borrowed("json"), SearchFormat::Json));
    push_pair(
        &mut stack,
        &mut stack_len,
        &mut overflow,
        (Cow::Borrowed("format"), fmt_str),
    );
    push_pair(
        &mut stack,
        &mut stack_len,
        &mut overflow,
        (Cow::Borrowed("q"), q_val),
    );

    out.reserve(raw.len() + 16);
    if let Some(mut vec) = overflow {
        vec.sort_unstable();
        write_sorted_pairs(out, &vec);
    } else {
        let slice = &mut stack[..stack_len];
        slice.sort_unstable();
        write_sorted_pairs(out, slice);
    }

    Ok(fmt_enum)
}

#[inline]
fn normalize_format_cow(trimmed: &str) -> (Cow<'static, str>, SearchFormat) {
    if trimmed.eq_ignore_ascii_case("json") {
        (Cow::Borrowed("json"), SearchFormat::Json)
    } else if trimmed.eq_ignore_ascii_case("html") {
        (Cow::Borrowed("html"), SearchFormat::Html)
    } else if trimmed.eq_ignore_ascii_case("csv") {
        (Cow::Borrowed("csv"), SearchFormat::Csv)
    } else if trimmed.eq_ignore_ascii_case("rss") {
        (Cow::Borrowed("rss"), SearchFormat::Rss)
    } else {
        let lower = trimmed.to_ascii_lowercase();
        let kind = SearchFormat::from_lower(&lower);
        (Cow::Owned(lower), kind)
    }
}

#[inline]
fn push_pair<'a>(
    stack: &mut [(Cow<'a, str>, Cow<'a, str>); 12],
    stack_len: &mut usize,
    overflow: &mut Option<Vec<(Cow<'a, str>, Cow<'a, str>)>>,
    pair: (Cow<'a, str>, Cow<'a, str>),
) {
    if let Some(vec) = overflow {
        vec.push(pair);
    } else if *stack_len < stack.len() {
        stack[*stack_len] = pair;
        *stack_len += 1;
    } else {
        let mut vec = Vec::with_capacity(stack.len() + 4);
        for slot in stack.iter_mut() {
            vec.push(std::mem::replace(
                slot,
                (Cow::Borrowed(""), Cow::Borrowed("")),
            ));
        }
        vec.push(pair);
        *overflow = Some(vec);
    }
}

#[inline]
fn write_sorted_pairs(out: &mut String, pairs: &[(Cow<'_, str>, Cow<'_, str>)]) {
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        append_percent_encoded(out, k);
        out.push('=');
        append_percent_encoded(out, v);
    }
}

#[inline]
fn percent_decode_cow(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    let Some(first_special) = bytes.iter().position(|&b| b == b'%' || b == b'+') else {
        return Cow::Borrowed(input);
    };
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..first_special]);
    let mut i = first_special;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Cow::Owned(
        String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    )
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Chunked percent-encoder copying contiguous unreserved spans via `push_str`.
#[inline]
fn append_percent_encoded(out: &mut String, input: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if !UNRESERVED[b as usize] {
            if start < i {
                out.push_str(&input[start..i]);
            }
            let enc = [b'%', HEX[(b >> 4) as usize], HEX[(b & 0x0F) as usize]];
            out.push_str(std::str::from_utf8(&enc).unwrap());
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push_str(&input[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonicalize(raw: &str) -> Result<(String, SearchFormat), &'static str> {
        let mut out = String::new();
        let fmt = canonicalize_into(raw, &mut out).map_err(|e| match e {
            QueryError::BadRequest(m) => m,
            QueryError::UriTooLong => "uri_too_long",
        })?;
        Ok((out, fmt))
    }

    #[test]
    fn fast_already_canonical_json_matches_strictly() {
        assert_eq!(
            fast_already_canonical_json("format=json&q=rust"),
            Some("format=json&q=rust")
        );
        assert_eq!(fast_already_canonical_json("format=json&q="), None);
        assert_eq!(
            fast_already_canonical_json("format=json&q=rust+async"),
            None
        );
        assert_eq!(
            fast_already_canonical_json("format=json&q=rust&extra=1"),
            None
        );
    }

    #[test]
    fn canonicalizes_and_sorts_query_parameters() {
        let (a, fa) = canonicalize("q=rust+lang&categories=it&safesearch=1").unwrap();
        let (b, fb) = canonicalize("safesearch=1&format=json&categories=it&q=rust%20lang").unwrap();
        assert_eq!(a, b);
        assert!(fa.wants_json());
        assert!(fb.wants_json());
        assert!(a.contains("safesearch=1"));
        assert!(a.contains("q=rust%20lang"));
    }

    #[test]
    fn deduplicates_format_lowercases_and_drops_empty_q_or_keys() {
        let (q1, f1) = canonicalize("q=rust&format=html&format=json").unwrap();
        assert_eq!(q1, "format=json&q=rust");
        assert!(f1.wants_json());

        let (q2, f2) = canonicalize("q=rust&format=JSON").unwrap();
        assert_eq!(q2, "format=json&q=rust");
        assert!(f2.wants_json());

        let (q3, _) = canonicalize("q=&q=rust").unwrap();
        assert_eq!(q3, "format=json&q=rust");

        let (q4, _) = canonicalize("q=rust&format=").unwrap();
        assert_eq!(q4, "format=json&q=rust");

        let (q5, _) = canonicalize("=foo&q=rust&flag").unwrap();
        assert_eq!(q5, "flag=&format=json&q=rust");
    }

    #[test]
    fn exact_12_and_more_parameters_never_duplicate_format() {
        let raw12 = "q=exact12&a=1&b=2&c=3&d=4&e=5&f=6&g=7&h=8&i=9&j=10&k=11";
        let (q12, f12) = canonicalize(raw12).unwrap();
        assert!(f12.wants_json());
        assert_eq!(q12.matches("format=json").count(), 1);

        let raw14 = "q=big&a=1&b=2&c=3&d=4&e=5&f=6&g=7&h=8&i=9&j=10&k=11&l=12&m=13";
        let (q14, _) = canonicalize(raw14).unwrap();
        assert_eq!(q14.matches("format=json").count(), 1);
    }

    #[test]
    fn rejects_missing_blank_too_long_or_too_many_params() {
        assert!(canonicalize("").is_err());
        assert!(canonicalize("format=json").is_err());
        assert!(canonicalize("q=%20%20+").is_err());

        let huge = format!("q={}", "a".repeat(MAX_QUERY_BYTES + 1));
        assert_eq!(canonicalize(&huge).unwrap_err(), "uri_too_long");

        let many = (0..=MAX_QUERY_PARAMS)
            .map(|i| format!("p{}=1", i))
            .collect::<Vec<_>>()
            .join("&");
        assert!(canonicalize(&format!("q=ok&{}", many)).is_err());
    }

    #[test]
    fn handles_utf8_malformed_percent_and_non_json_formats() {
        let (q, f) = canonicalize("q=caf%C3%A9&format=HTML").unwrap();
        assert!(!f.wants_json());
        assert!(q.contains("format=html"));
        assert!(q.contains("q=caf%C3%A9"));

        let (q_bad_pct, _) = canonicalize("q=100%ZZ%").unwrap();
        assert!(q_bad_pct.contains("q=100%25ZZ%25"));

        let (_, f_csv) = canonicalize("q=data&format=csv").unwrap();
        assert_eq!(f_csv.default_content_type(), CT_CSV_UTF8);
        let (_, f_rss) = canonicalize("q=news&format=rss").unwrap();
        assert_eq!(f_rss.default_content_type(), CT_RSS_UTF8);
    }

    #[test]
    fn cache_control_bypass_handles_multiple_headers_and_pragma() {
        let mut h = HeaderMap::new();
        assert!(!should_bypass_cache(&h));

        h.append(CACHE_CONTROL, HeaderValue::from_static("public"));
        h.append(CACHE_CONTROL, HeaderValue::from_static("max-age=0"));
        assert!(should_bypass_cache(&h));

        let mut h2 = HeaderMap::new();
        h2.insert(CACHE_CONTROL, HeaderValue::from_static("NO-STORE"));
        assert!(should_bypass_cache(&h2));

        let mut h3 = HeaderMap::new();
        h3.insert(PRAGMA, HeaderValue::from_static("no-cache"));
        assert!(should_bypass_cache(&h3));
    }
}
