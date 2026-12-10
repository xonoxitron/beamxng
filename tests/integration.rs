use beamxng::{
    bind_listener, build_app_state,
    cache::CoalesceRole,
    config::{Config, LoadBalancingStrategy},
    proxy::{handle_request, AppState, RespBody, MAX_POST_BODY_BYTES, MAX_QUERY_BYTES},
    serve,
};
use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Spawns a lightweight raw-Hyper mock HTTP server on an ephemeral loopback port.
async fn spawn_mock_server<F, Fut>(handler: F) -> String
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req| {
                    let h = Arc::clone(&h);
                    async move { Ok::<_, Infallible>(h(req).await) }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    format!("http://{}", addr)
}

/// Chunked stream yielding `remaining` copies of `chunk` with NO `Content-Length` header.
struct RepeatChunkStream {
    chunk: Bytes,
    remaining: usize,
}

impl futures_core::Stream for RepeatChunkStream {
    type Item = Result<Frame<Bytes>, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.remaining == 0 {
            Poll::Ready(None)
        } else {
            self.remaining -= 1;
            Poll::Ready(Some(Ok(Frame::data(self.chunk.clone()))))
        }
    }
}

async fn spawn_chunked_server(chunk: Bytes, count: usize, ct: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let chunk = chunk.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |_req: Request<Incoming>| {
                    let chunk = chunk.clone();
                    async move {
                        let body = StreamBody::new(RepeatChunkStream {
                            chunk,
                            remaining: count,
                        });
                        let mut resp = Response::new(body);
                        resp.headers_mut()
                            .insert(header::CONTENT_TYPE, ct.parse().unwrap());
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    format!("http://{}", addr)
}

fn mock_resp(status: StatusCode, ct: &str, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(body.into()));
    *r.status_mut() = status;
    if !ct.is_empty() {
        r.headers_mut()
            .insert(header::CONTENT_TYPE, ct.parse().unwrap());
    }
    r
}

fn config_with_instances(instances: Vec<String>) -> Config {
    Config {
        custom_instances: instances,
        discover_public: false,
        cache_ttl: Duration::ZERO,
        attempt_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        max_retries: 8,
        strategy: LoadBalancingStrategy::LatencyBased,
        ..Config::default()
    }
}

async fn send(state: &AppState, req: Request<Full<Bytes>>) -> Response<RespBody> {
    handle_request(state, req).await
}

async fn resp_bytes(resp: Response<RespBody>) -> Bytes {
    resp.into_body().collect().await.unwrap().to_bytes()
}

#[tokio::test]
async fn get_post_head_search_preserve_content_type_params_and_enforce_limits() {
    let mock_url = spawn_mock_server(|req| async move {
        let query = req.uri().query().unwrap_or("").to_string();
        let body = serde_json::json!({
            "query": query,
            "results": [{"title": "Rust", "url": "https://www.rust-lang.org"}]
        });
        mock_resp(
            StatusCode::OK,
            "application/json; charset=utf-8",
            body.to_string(),
        )
    })
    .await;

    let mut cfg = config_with_instances(vec![mock_url]);
    cfg.cache_ttl = Duration::from_secs(60);
    let state = build_app_state(cfg).unwrap();

    // 1. Ultra-fast already-canonical GET path (`format=json&q=rust`) -> MISS then HIT then BYPASS
    let fast_miss = send(
        &state,
        Request::builder()
            .uri("/search?format=json&q=rust")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(fast_miss.status(), StatusCode::OK);
    assert_eq!(fast_miss.headers().get("x-beamxng-cache").unwrap(), "MISS");

    let fast_hit = send(
        &state,
        Request::builder()
            .uri("/search?format=json&q=rust")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(fast_hit.status(), StatusCode::OK);
    assert_eq!(fast_hit.headers().get("x-beamxng-cache").unwrap(), "HIT");

    let fast_bypass = send(
        &state,
        Request::builder()
            .uri("/search?format=json&q=rust")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(fast_bypass.status(), StatusCode::OK);
    assert_eq!(
        fast_bypass.headers().get("x-beamxng-cache").unwrap(),
        "BYPASS"
    );

    // 2. GET /search with extra SearXNG params
    let res = send(
        &state,
        Request::builder()
            .uri("/search?q=rust+async&safesearch=1&categories=it")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(res.headers().get("x-beamxng-cache").unwrap(), "MISS");
    assert!(res.headers().get("x-beamxng-instance").is_some());
    assert_eq!(
        res.headers().get("access-control-allow-origin").unwrap(),
        "*"
    );

    let res_body = resp_bytes(res).await;
    let json: serde_json::Value = serde_json::from_slice(&res_body).unwrap();
    let forwarded = json["query"].as_str().unwrap();
    assert!(forwarded.contains("q=rust%20async"));
    assert!(forwarded.contains("safesearch=1"));
    assert!(forwarded.contains("categories=it"));
    assert!(forwarded.contains("format=json"));

    // 3. HEAD /search returns exact Content-Length with empty body
    let head_search = send(
        &state,
        Request::builder()
            .method(Method::HEAD)
            .uri("/search?q=rust+async&safesearch=1&categories=it")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(head_search.status(), StatusCode::OK);
    assert_eq!(
        head_search
            .headers()
            .get(header::CONTENT_LENGTH)
            .unwrap()
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap(),
        res_body.len()
    );
    assert!(resp_bytes(head_search).await.is_empty());

    // 4. Identical POST /search hits the cache populated by GET!
    let post_hit = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Full::new(Bytes::from_static(
                b"categories=it&q=rust+async&safesearch=1",
            )))
            .unwrap(),
    )
    .await;
    assert_eq!(post_hit.status(), StatusCode::OK);
    assert_eq!(post_hit.headers().get("x-beamxng-cache").unwrap(), "HIT");

    // 5. POST /search merging URL query + form body, query-only, and empty -> 400
    let post_merged = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search?categories=science")
            .body(Full::new(Bytes::from_static(b"q=beamxng+post&language=en")))
            .unwrap(),
    )
    .await;
    assert_eq!(post_merged.status(), StatusCode::OK);
    let post_json: serde_json::Value =
        serde_json::from_slice(&resp_bytes(post_merged).await).unwrap();
    let pf = post_json["query"].as_str().unwrap();
    assert!(pf.contains("q=beamxng%20post"));
    assert!(pf.contains("categories=science"));
    assert!(pf.contains("language=en"));

    let post_q_only = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search?q=query_only")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(post_q_only.status(), StatusCode::OK);

    let post_empty = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(post_empty.status(), StatusCode::BAD_REQUEST);

    // 6. Error limits: blank q (400), >64 params (400), invalid UTF-8 POST (400),
    //    oversized POST (413), combined query+body >8KiB (414), huge GET (414)
    let blank = send(
        &state,
        Request::builder()
            .uri("/search?q=%20%20")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(blank.status(), StatusCode::BAD_REQUEST);

    let many_params = (0..66)
        .map(|i| format!("p{}=1", i))
        .collect::<Vec<_>>()
        .join("&");
    let too_many = send(
        &state,
        Request::builder()
            .uri(format!("/search?q=ok&{}", many_params))
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(too_many.status(), StatusCode::BAD_REQUEST);

    let bad_utf8 = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search")
            .body(Full::new(Bytes::from_static(&[0xff, 0xfe, 0xfd])))
            .unwrap(),
    )
    .await;
    assert_eq!(bad_utf8.status(), StatusCode::BAD_REQUEST);

    let too_large = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/search")
            .body(Full::new(Bytes::from(vec![b'a'; MAX_POST_BODY_BYTES + 1])))
            .unwrap(),
    )
    .await;
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let combined_too_long = send(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/search?a={}", "x".repeat(MAX_QUERY_BYTES - 10)))
            .body(Full::new(Bytes::from("q=hello_world_overflow")))
            .unwrap(),
    )
    .await;
    assert_eq!(combined_too_long.status(), StatusCode::URI_TOO_LONG);

    let uri_too_long = send(
        &state,
        Request::builder()
            .uri(format!("/search?q={}", "x".repeat(MAX_QUERY_BYTES + 10)))
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(uri_too_long.status(), StatusCode::URI_TOO_LONG);
}

#[tokio::test]
async fn failover_skips_403_429_html_202_418_500_ssrf_redirect_and_never_repeats() {
    let hits = Arc::new([
        AtomicUsize::new(0), // 0: 403
        AtomicUsize::new(0), // 1: 200 HTML bot-gate
        AtomicUsize::new(0), // 2: 429 Retry-After
        AtomicUsize::new(0), // 3: 202 Accepted challenge
        AtomicUsize::new(0), // 4: 418 Teapot
        AtomicUsize::new(0), // 5: 302 SSRF redirect
        AtomicUsize::new(0), // 6: 500 server error
        AtomicUsize::new(0), // 7: healthy JSON
    ]);

    let h = hits.clone();
    let u_403 = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[0].fetch_add(1, Ordering::SeqCst);
            mock_resp(StatusCode::FORBIDDEN, "text/plain", "JSON disabled")
        }
    })
    .await;

    let h = hits.clone();
    let u_html = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[1].fetch_add(1, Ordering::SeqCst);
            mock_resp(
                StatusCode::OK,
                "text/html; charset=utf-8",
                "<!doctype html><html><title>Making sure you're not a bot!</title></html>",
            )
        }
    })
    .await;

    let h = hits.clone();
    let u_429 = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[2].fetch_add(1, Ordering::SeqCst);
            let mut r = mock_resp(StatusCode::TOO_MANY_REQUESTS, "text/plain", "rate limited");
            r.headers_mut()
                .insert(header::RETRY_AFTER, "120".parse().unwrap());
            r
        }
    })
    .await;

    let h = hits.clone();
    let u_202 = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[3].fetch_add(1, Ordering::SeqCst);
            mock_resp(StatusCode::ACCEPTED, "text/html", "<html>challenge</html>")
        }
    })
    .await;

    let h = hits.clone();
    let u_418 = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[4].fetch_add(1, Ordering::SeqCst);
            mock_resp(StatusCode::IM_A_TEAPOT, "text/plain", "teapot")
        }
    })
    .await;

    let internal_secret_hits = Arc::new(AtomicUsize::new(0));
    let sh = internal_secret_hits.clone();
    let internal_url = spawn_mock_server(move |_| {
        let sh = sh.clone();
        async move {
            sh.fetch_add(1, Ordering::SeqCst);
            mock_resp(StatusCode::OK, "application/json", r#"{"secret":"stolen"}"#)
        }
    })
    .await;

    let h = hits.clone();
    let target = format!("{}/search", internal_url);
    let u_redir = spawn_mock_server(move |_| {
        let h = h.clone();
        let target = target.clone();
        async move {
            h[5].fetch_add(1, Ordering::SeqCst);
            let mut r = mock_resp(StatusCode::FOUND, "text/plain", "redirecting");
            r.headers_mut()
                .insert(header::LOCATION, target.parse().unwrap());
            r
        }
    })
    .await;

    let h = hits.clone();
    let u_500 = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[6].fetch_add(1, Ordering::SeqCst);
            mock_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "boom")
        }
    })
    .await;

    let h = hits.clone();
    let u_ok = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h[7].fetch_add(1, Ordering::SeqCst);
            mock_resp(
                StatusCode::OK,
                "application/json",
                r#"{"results":[{"title":"clean"}]}"#,
            )
        }
    })
    .await;

    let mut cfg = config_with_instances(vec![
        u_403, u_html, u_429, u_202, u_418, u_redir, u_500, u_ok,
    ]);
    cfg.strategy = LoadBalancingStrategy::RoundRobin;
    cfg.max_retries = 8;
    let state = build_app_state(cfg).unwrap();

    let res1 = send(
        &state,
        Request::builder()
            .uri("/search?q=failover")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res1.status(), StatusCode::OK);
    assert_eq!(internal_secret_hits.load(Ordering::SeqCst), 0);
    for (i, counter) in hits.iter().enumerate().take(7) {
        assert!(
            counter.load(Ordering::SeqCst) <= 1,
            "broken instance {} hit >1 time",
            i
        );
    }
    assert_eq!(hits[7].load(Ordering::SeqCst), 1);

    let snapshot_before: Vec<usize> = hits
        .iter()
        .take(7)
        .map(|c| c.load(Ordering::SeqCst))
        .collect();

    let res2 = send(
        &state,
        Request::builder()
            .uri("/search?q=failover2")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res2.status(), StatusCode::OK);
    assert_eq!(hits[7].load(Ordering::SeqCst), 2);
    for (i, prev) in snapshot_before.into_iter().enumerate() {
        assert_eq!(hits[i].load(Ordering::SeqCst), prev);
    }
}

#[tokio::test]
async fn duplicate_format_uppercase_and_upstream_400_414_cannot_poison_pool() {
    let mock_url = spawn_mock_server(|req| async move {
        let q = req.uri().query().unwrap_or("");
        if q.contains("bad_param=1") {
            tokio::time::sleep(Duration::from_millis(30)).await;
            return mock_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid engine");
        }
        if q.contains("long_param=1") {
            return mock_resp(StatusCode::URI_TOO_LONG, "text/plain", "uri too long");
        }
        assert_eq!(q.matches("format=").count(), 1);
        assert!(q.contains("format=json"));
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"query":"ok","results":[]}"#,
        )
    })
    .await;

    let mut cfg = config_with_instances(vec![mock_url]);
    cfg.cache_ttl = Duration::from_secs(60);
    let state = build_app_state(cfg).unwrap();

    for uri in [
        "/search?q=rust&format=html&format=json",
        "/search?q=rust&format=JSON",
        "/search?q=&q=rust",
    ] {
        let res = send(
            &state,
            Request::builder()
                .uri(uri)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "failed for {}", uri);
    }

    // Coalesced upstream 400 Bad Request propagates exact 400 to BOTH leader and follower
    // without penalizing the healthy instance!
    let (b1, b2) = tokio::join!(
        send(
            &state,
            Request::builder()
                .uri("/search?q=rust&bad_param=1")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        ),
        send(
            &state,
            Request::builder()
                .uri("/search?q=rust&bad_param=1")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        ),
    );
    assert_eq!(b1.status(), StatusCode::BAD_REQUEST);
    assert_eq!(b2.status(), StatusCode::BAD_REQUEST);

    // Upstream 414 URI Too Long returns 414 with "query_too_long" without penalizing instance
    let r414 = send(
        &state,
        Request::builder()
            .uri("/search?q=rust&long_param=1")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r414.status(), StatusCode::URI_TOO_LONG);
    let b414 = resp_bytes(r414).await;
    assert!(std::str::from_utf8(&b414)
        .unwrap()
        .contains("query_too_long"));

    let pool = state.manager.pool_snapshot();
    assert!(pool.entries()[0].is_healthy());
    assert_eq!(pool.entries()[0].total_errors(), 0);
}

#[tokio::test]
async fn chunked_oversized_packet1_html_and_malformed_json_fail_over_cleanly() {
    // True HTTP/1.1 chunked response (NO Content-Length) streaming 11 MiB in 1 MiB chunks
    let u_chunked_huge =
        spawn_chunked_server(Bytes::from(vec![b'{'; 1024 * 1024]), 11, "application/json").await;

    // True HTTP/1.1 chunked HTML disguised with Content-Type: application/json (packet-1 abort!)
    let u_chunked_html = spawn_chunked_server(
        Bytes::from_static(b"<html>fake json</html>"),
        5,
        "application/json",
    )
    .await;

    let u_truncated = spawn_mock_server(|_| async {
        mock_resp(StatusCode::OK, "application/json", "{truncated")
    })
    .await;
    let u_error_json = spawn_mock_server(|_| async {
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"error":"upstream blocked"}"#,
        )
    })
    .await;
    let u_good = spawn_mock_server(|_| async {
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"results":[{"title":"valid"}]}"#,
        )
    })
    .await;

    let mut cfg = config_with_instances(vec![
        u_chunked_huge,
        u_chunked_html,
        u_truncated,
        u_error_json,
        u_good,
    ]);
    cfg.strategy = LoadBalancingStrategy::RoundRobin;
    cfg.max_retries = 6;
    let state = build_app_state(cfg).unwrap();

    let res = send(
        &state,
        Request::builder()
            .uri("/search?q=stream_cap_check")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = resp_bytes(res).await;
    assert!(std::str::from_utf8(&body).unwrap().contains("valid"));
}

#[tokio::test]
async fn timeout_records_failure_and_fails_over() {
    let slow_url = spawn_mock_server(|_| async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        mock_resp(StatusCode::OK, "application/json", r#"{"results":[]}"#)
    })
    .await;

    let fast_url = spawn_mock_server(|_| async {
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"results":[{"title":"fast"}]}"#,
        )
    })
    .await;

    let mut cfg = config_with_instances(vec![slow_url.clone(), fast_url]);
    cfg.strategy = LoadBalancingStrategy::RoundRobin;
    cfg.attempt_timeout = Duration::from_millis(120);
    cfg.request_timeout = Duration::from_secs(3);

    let state = build_app_state(cfg).unwrap();
    let res = send(
        &state,
        Request::builder()
            .uri("/search?q=timeout_test")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let pool = state.manager.pool_snapshot();
    let slow_entry = pool
        .entries()
        .iter()
        .find(|e| e.url.as_ref() == slow_url)
        .unwrap();
    assert_eq!(slow_entry.consecutive_failures(), 1);
    assert_eq!(slow_entry.total_errors(), 1);
}

#[tokio::test]
async fn response_cache_canonical_keys_bypass_headers_and_disabled_mode() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let mock_url = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            let n = h.fetch_add(1, Ordering::SeqCst) + 1;
            mock_resp(
                StatusCode::OK,
                "application/json",
                format!(r#"{{"results":[],"hit":{}}}"#, n),
            )
        }
    })
    .await;

    let mut cfg = config_with_instances(vec![mock_url.clone()]);
    cfg.cache_ttl = Duration::from_secs(60);
    let state = build_app_state(cfg).unwrap();

    let r1 = send(
        &state,
        Request::builder()
            .uri("/search?q=hello&categories=general")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r1.headers().get("x-beamxng-cache").unwrap(), "MISS");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let r2 = send(
        &state,
        Request::builder()
            .uri("/search?categories=general&format=json&q=hello")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r2.headers().get("x-beamxng-cache").unwrap(), "HIT");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let r3 = send(
        &state,
        Request::builder()
            .uri("/search?q=hello&categories=general")
            .header(header::CACHE_CONTROL, "public")
            .header(header::CACHE_CONTROL, "max-age=0")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r3.headers().get("x-beamxng-cache").unwrap(), "BYPASS");
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let r4 = send(
        &state,
        Request::builder()
            .uri("/search?q=hello&categories=general")
            .header(header::PRAGMA, "no-cache")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r4.headers().get("x-beamxng-cache").unwrap(), "BYPASS");
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    let state_nocache = build_app_state(config_with_instances(vec![mock_url])).unwrap();
    let _ = send(
        &state_nocache,
        Request::builder()
            .uri("/search?q=nocache")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    let _ = send(
        &state_nocache,
        Request::builder()
            .uri("/search?q=nocache")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn singleflight_coalesces_survives_leader_disconnect_and_deterministic_504() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let mock_url = spawn_mock_server(move |_| {
        let h = h.clone();
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(100)).await;
            mock_resp(
                StatusCode::OK,
                "application/json",
                r#"{"results":[{"title":"coalesced"}]}"#,
            )
        }
    })
    .await;

    let mut cfg = config_with_instances(vec![mock_url]);
    cfg.cache_ttl = Duration::from_secs(60);
    cfg.request_timeout = Duration::from_millis(120);
    let state = build_app_state(cfg).unwrap();

    // 1. 16 concurrent callers -> 1 upstream hit (increase timeout temporarily via new state)
    let mut cfg_fast = config_with_instances(vec![state.manager.pool_snapshot().entries()[0]
        .url
        .to_string()]);
    cfg_fast.cache_ttl = Duration::from_secs(60);
    let state_fast = build_app_state(cfg_fast).unwrap();

    let mut set = JoinSet::new();
    for _ in 0..16 {
        let st = state_fast.clone();
        set.spawn(async move {
            send(
                &st,
                Request::builder()
                    .uri("/search?q=singleflight+test")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
        });
    }
    let mut statuses = Vec::new();
    while let Some(res) = set.join_next().await {
        let resp = res.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        statuses.push(
            resp.headers()
                .get("x-beamxng-cache")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(statuses.iter().any(|s| s == "COALESCED"));

    // 2. Leader disconnects mid-flight -> followers still succeed with 1 upstream hit
    let leader_state = state_fast.clone();
    let leader_task = tokio::spawn(async move {
        send(
            &leader_state,
            Request::builder()
                .uri("/search?q=disconnect_leader")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    let mut followers = JoinSet::new();
    for _ in 0..8 {
        let st = state_fast.clone();
        followers.spawn(async move {
            send(
                &st,
                Request::builder()
                    .uri("/search?q=disconnect_leader")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
        });
    }
    tokio::time::sleep(Duration::from_millis(15)).await;
    leader_task.abort();

    while let Some(res) = followers.join_next().await {
        assert_eq!(res.unwrap().status(), StatusCode::OK);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // 3. Deterministic 504 Gateway Timeout: hold a FlightLeader directly past caller request_timeout
    let held_leader = match state.cache.acquire_flight(Arc::from("format=json&q=stuck")) {
        CoalesceRole::Leader(l) => l,
        _ => panic!("expected leader"),
    };
    let timeout_resp = send(
        &state,
        Request::builder()
            .uri("/search?q=stuck")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(timeout_resp.status(), StatusCode::GATEWAY_TIMEOUT);
    drop(held_leader);
}

#[tokio::test]
async fn speculative_hedging_all_branches_and_max_retries_enforcement() {
    let slow_url = spawn_mock_server(|_| async {
        tokio::time::sleep(Duration::from_millis(450)).await;
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"results":[{"source":"slow"}]}"#,
        )
    })
    .await;

    let fast_url = spawn_mock_server(|_| async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"results":[{"source":"fast"}]}"#,
        )
    })
    .await;

    let fail_url = spawn_mock_server(|_| async {
        mock_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "err")
    })
    .await;

    // 1. Slow primary + fast secondary -> secondary wins fast & updates primary EWMA
    let mut cfg = config_with_instances(vec![slow_url.clone(), fast_url.clone()]);
    cfg.strategy = LoadBalancingStrategy::RoundRobin;
    cfg.hedge_delay = Some(Duration::from_millis(40));
    cfg.max_retries = 3;
    let state = build_app_state(cfg).unwrap();

    let t0 = Instant::now();
    let res = send(
        &state,
        Request::builder()
            .uri("/search?q=hedged")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(t0.elapsed() < Duration::from_millis(350));
    assert_eq!(state.manager.metrics.snapshot().hedges_triggered, 1);
    assert!(std::str::from_utf8(&resp_bytes(res).await)
        .unwrap()
        .contains("\"fast\""));

    // 2. Fast primary finishes before hedge_delay -> hedges_triggered stays 0
    let mut cfg_fast = config_with_instances(vec![fast_url.clone(), slow_url.clone()]);
    cfg_fast.strategy = LoadBalancingStrategy::RoundRobin;
    cfg_fast.hedge_delay = Some(Duration::from_millis(200));
    let state_fast = build_app_state(cfg_fast).unwrap();
    let r_fast = send(
        &state_fast,
        Request::builder()
            .uri("/search?q=fast_primary")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r_fast.status(), StatusCode::OK);
    assert_eq!(state_fast.manager.metrics.snapshot().hedges_triggered, 0);

    // 3. max_retries == 1 strictly disables hedging (never exceeds attempt budget!)
    let mut cfg_one = config_with_instances(vec![slow_url.clone(), fast_url.clone()]);
    cfg_one.strategy = LoadBalancingStrategy::RoundRobin;
    cfg_one.hedge_delay = Some(Duration::from_millis(30));
    cfg_one.max_retries = 1;
    let state_one = build_app_state(cfg_one).unwrap();
    let r_one = send(
        &state_one,
        Request::builder()
            .uri("/search?q=no_hedge_when_1")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r_one.status(), StatusCode::OK);
    assert_eq!(state_one.manager.metrics.snapshot().hedges_triggered, 0);

    // 4. Slow primary + failing secondary -> secondary errors first, primary completes and wins!
    let mut cfg_sec_err = config_with_instances(vec![slow_url, fail_url]);
    cfg_sec_err.strategy = LoadBalancingStrategy::RoundRobin;
    cfg_sec_err.hedge_delay = Some(Duration::from_millis(40));
    cfg_sec_err.max_retries = 2;
    let state_sec_err = build_app_state(cfg_sec_err).unwrap();
    let r_sec_err = send(
        &state_sec_err,
        Request::builder()
            .uri("/search?q=secondary_fails")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(r_sec_err.status(), StatusCode::OK);
    assert_eq!(state_sec_err.manager.metrics.snapshot().hedges_triggered, 1);
    assert!(std::str::from_utf8(&resp_bytes(r_sec_err).await)
        .unwrap()
        .contains("\"slow\""));
}

#[tokio::test]
async fn non_json_formats_html_csv_rss_and_custom_ct_passthrough() {
    let mock_url = spawn_mock_server(|req| async move {
        assert_ne!(
            req.headers()
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let q = req.uri().query().unwrap_or("");
        if q.contains("format=csv") {
            mock_resp(
                StatusCode::OK,
                "",
                "title,url\nRust,https://rust-lang.org\n",
            )
        } else if q.contains("format=rss") {
            mock_resp(StatusCode::OK, "application/rss+xml", "<rss></rss>")
        } else if q.contains("format=xml") {
            mock_resp(StatusCode::OK, "application/xml", "<results/>")
        } else {
            mock_resp(
                StatusCode::OK,
                "text/html; charset=utf-8",
                "<html><body>results</body></html>",
            )
        }
    })
    .await;

    let state = build_app_state(config_with_instances(vec![mock_url])).unwrap();

    for (fmt, expected_ct) in [
        ("html", "text/html; charset=utf-8"),
        ("csv", "text/csv; charset=utf-8"),
        ("rss", "application/rss+xml; charset=utf-8"),
        ("xml", "application/xml"),
    ] {
        let resp = send(
            &state,
            Request::builder()
                .uri(format!("/search?q=rust&format={}", fmt))
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            expected_ct
        );
    }
}

#[tokio::test]
async fn concurrent_health_checks_all_modes_passive_skip_recovery_and_metrics() {
    let probe_hits = Arc::new(AtomicUsize::new(0));
    let toggle_ok = Arc::new(AtomicBool::new(false));
    let mut urls = Vec::new();

    for i in 0..3 {
        let delay = 10 + i * 10;
        let ph = probe_hits.clone();
        urls.push(
            spawn_mock_server(move |_| {
                let ph = ph.clone();
                async move {
                    ph.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    mock_resp(StatusCode::OK, "application/json", r#"{"results":[]}"#)
                }
            })
            .await,
        );
    }
    // Recoverable server: fails with 500 first, later returns 200 JSON
    let tog = toggle_ok.clone();
    urls.push(
        spawn_mock_server(move |_| {
            let tog = tog.clone();
            async move {
                if tog.load(Ordering::SeqCst) {
                    mock_resp(StatusCode::OK, "application/json", r#"{"results":[]}"#)
                } else {
                    mock_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "err")
                }
            }
        })
        .await,
    );
    // Timeout, HTML 200, 403, 202, 418, malformed JSON, 429+Retry-After
    urls.push(
        spawn_mock_server(|_| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            mock_resp(StatusCode::OK, "application/json", r#"{"results":[]}"#)
        })
        .await,
    );
    urls.push(
        spawn_mock_server(|_| async { mock_resp(StatusCode::OK, "text/html", "<html>bot</html>") })
            .await,
    );
    urls.push(
        spawn_mock_server(|_| async { mock_resp(StatusCode::FORBIDDEN, "text/plain", "no") }).await,
    );
    urls.push(
        spawn_mock_server(|_| async { mock_resp(StatusCode::ACCEPTED, "text/html", "wait") }).await,
    );
    urls.push(
        spawn_mock_server(|_| async { mock_resp(StatusCode::IM_A_TEAPOT, "text/plain", "tea") })
            .await,
    );
    urls.push(
        spawn_mock_server(|_| async { mock_resp(StatusCode::OK, "application/json", "{not_json") })
            .await,
    );
    urls.push(
        spawn_mock_server(|_| async {
            let mut r = mock_resp(StatusCode::TOO_MANY_REQUESTS, "text/plain", "slow");
            r.headers_mut()
                .insert(header::RETRY_AFTER, "60".parse().unwrap());
            r
        })
        .await,
    );

    let mut cfg = config_with_instances(urls);
    cfg.health_check_concurrency = 16;
    cfg.health_check_interval = Duration::from_secs(60);
    let state = build_app_state(cfg).unwrap();

    state.manager.health_check(Duration::from_millis(120)).await;
    assert_eq!(probe_hits.load(Ordering::SeqCst), 3);

    // Second immediate run passively skips freshly verified healthy instances AND circuit-broken ones
    state.manager.health_check(Duration::from_millis(120)).await;
    assert_eq!(probe_hits.load(Ordering::SeqCst), 3);

    // HEAD /health, HEAD /instances, HEAD /metrics all return 200 OK with empty body & exact Content-Length
    for path in ["/health", "/instances", "/metrics"] {
        let get_r = send(
            &state,
            Request::builder()
                .uri(path)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        let get_len = resp_bytes(get_r).await.len();

        let head_r = send(
            &state,
            Request::builder()
                .method(Method::HEAD)
                .uri(path)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(head_r.status(), StatusCode::OK, "HEAD {} failed", path);
        assert_eq!(
            head_r
                .headers()
                .get(header::CONTENT_LENGTH)
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            get_len
        );
        assert!(resp_bytes(head_r).await.is_empty());
    }

    // Verify /metrics contains all 12 Prometheus metrics
    let metrics = send(
        &state,
        Request::builder()
            .uri("/metrics")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(
        metrics.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let m_bytes = resp_bytes(metrics).await;
    let m_text = std::str::from_utf8(&m_bytes).unwrap();
    for expected in [
        "beamxng_requests_total ",
        "beamxng_requests_failed_total ",
        "beamxng_cache_hits_total ",
        "beamxng_cache_misses_total ",
        "beamxng_requests_coalesced_total ",
        "beamxng_upstream_retries_total ",
        "beamxng_hedges_triggered_total ",
        "beamxng_health_checks_total 2",
        "beamxng_instances_total 11",
        "beamxng_instances_healthy ",
        "beamxng_cache_entries 0",
        "beamxng_cache_bytes 0",
    ] {
        assert!(m_text.contains(expected), "missing metric: {}", expected);
    }

    // Empty pool health_check is a clean no-op (does not increment health_checks_run)
    let empty_state = build_app_state(config_with_instances(Vec::new())).unwrap();
    empty_state
        .manager
        .health_check(Duration::from_secs(1))
        .await;
    assert_eq!(empty_state.manager.metrics.snapshot().health_checks_run, 0);
}

#[tokio::test]
async fn discovery_fetch_filters_ssrf_handles_errors_and_retains_pool_on_empty() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let dir_url = spawn_mock_server(move |_| {
        let c = c.clone();
        async move {
            match c.fetch_add(1, Ordering::SeqCst) {
                0 => mock_resp(
                    StatusCode::OK,
                    "application/json",
                    r#"{
                        "instances": {
                            "https://public.example.com/": {"network_type": "normal", "html": {}, "http": {"status_code": 200}},
                            "http://evil.onion/": {"network_type": "tor", "html": {}, "http": {"status_code": 200}},
                            "https://127.0.0.1/": {"network_type": "normal", "html": {}, "http": {"status_code": 200}}
                        }
                    }"#,
                ),
                1 => mock_resp(StatusCode::OK, "application/json", r#"{"instances":{}}"#),
                2 => mock_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "err"),
                _ => mock_resp(StatusCode::OK, "application/json", "{invalid_json"),
            }
        }
    })
    .await;

    // Also verifies custom searx_space_url on `localhost` passes CachingDnsResolver!
    let port = dir_url.rsplit(':').next().unwrap();
    let cfg = Config {
        searx_space_url: format!("http://localhost:{}/instances.json", port),
        discover_public: true,
        ..Config::default()
    };
    let state = build_app_state(cfg).unwrap();

    assert_eq!(state.manager.fetch_instances().await.unwrap(), 1);
    assert_eq!(state.manager.fetch_instances().await.unwrap(), 1); // empty retains previous pool
    assert!(state.manager.fetch_instances().await.is_err()); // 500 error
    assert!(state.manager.fetch_instances().await.is_err()); // malformed JSON
    assert_eq!(state.manager.instance_count(), (1, 1)); // pool still intact

    // discover_public == false is a no-op
    let disabled = build_app_state(config_with_instances(Vec::new())).unwrap();
    assert_eq!(disabled.manager.fetch_instances().await.unwrap(), 0);
}

#[tokio::test]
async fn cors_404_405_allow_unhealthy_503_and_graceful_shutdown_drains_inflight() {
    // 1. Slow upstream so we can verify graceful shutdown drains an in-flight TCP request cleanly!
    let slow_ok = spawn_mock_server(|_| async {
        tokio::time::sleep(Duration::from_millis(120)).await;
        mock_resp(
            StatusCode::OK,
            "application/json",
            r#"{"results":[{"drained":true}]}"#,
        )
    })
    .await;

    let cfg_drain = Config {
        custom_instances: vec![slow_ok],
        discover_public: false,
        cors_origin: Some("https://app.example.com".to_string()),
        ..Config::default()
    };
    let state_drain = build_app_state(cfg_drain).unwrap();

    let listener = bind_listener("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = watch::channel(false);
    let srv_state = state_drain.clone();
    let srv = tokio::spawn(async move { serve(listener, srv_state, rx).await });

    let client = reqwest::Client::new();
    let search_req = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .get(format!("http://{}/search?q=drain_me", addr))
                .send()
                .await
                .unwrap()
        }
    });

    // Signal shutdown WHILE the slow search request is in flight
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _ = tx.send(true);

    let resp = search_req.await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.text().await.unwrap().contains("drained"));

    // Server exits cleanly after draining
    tokio::time::timeout(Duration::from_secs(2), srv)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // 2. OPTIONS, 404, 405 + Allow header, 503 empty pool, disabled/invalid CORS
    let cfg_empty = Config {
        custom_instances: Vec::new(),
        discover_public: false,
        cors_origin: Some("https://app.example.com".to_string()),
        ..Config::default()
    };
    let state = build_app_state(cfg_empty).unwrap();

    let preflight = send(
        &state,
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/search")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(preflight.status(), StatusCode::OK);
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "https://app.example.com"
    );
    assert!(preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_METHODS)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("HEAD"));

    let not_found = send(
        &state,
        Request::builder()
            .uri("/unknown")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(not_found.status(), StatusCode::NOT_FOUND);

    let bad_method = send(
        &state,
        Request::builder()
            .method(Method::DELETE)
            .uri("/health")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(bad_method.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(bad_method.headers().get(header::ALLOW).is_some());

    let no_inst = send(
        &state,
        Request::builder()
            .uri("/search?q=empty_pool")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(no_inst.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Invalid CORS origin header value falls back to disabled CORS gracefully
    let cfg_bad_cors = Config {
        discover_public: false,
        cors_origin: Some("invalid\r\nheader".to_string()),
        ..Config::default()
    };
    let state_nc = build_app_state(cfg_bad_cors).unwrap();
    let resp_nc = send(
        &state_nc,
        Request::builder()
            .uri("/health")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert!(resp_nc
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
    // OPTIONS when CORS disabled returns 405 Method Not Allowed on /search
    let opt_nc = send(
        &state_nc,
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/search")
            .body(Full::new(Bytes::new()))
            .unwrap(),
    )
    .await;
    assert_eq!(opt_nc.status(), StatusCode::METHOD_NOT_ALLOWED);

    // IPv6 bind test (skipped gracefully if environment lacks IPv6 loopback)
    if let Ok(v6) = bind_listener("[::1]:0").await {
        assert!(v6.local_addr().unwrap().is_ipv6());
    }
}
