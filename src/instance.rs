use anyhow::Result;
use arc_swap::{ArcSwap, ArcSwapOption};
use bytes::{Bytes, BytesMut};
use http::HeaderValue;
use reqwest::header::ACCEPT;
use reqwest::StatusCode;
use serde::de::IgnoredAny;
use serde::Deserialize;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};
use url::{Host, Url};

use crate::config::{Config, LoadBalancingStrategy};
use crate::dns::is_global_ip;

const FAILURE_THRESHOLD: u32 = 3;
const DEFAULT_UNMEASURED_LATENCY_US: u64 = 500_000; // 500ms neutral baseline
const MAX_HEALTH_BODY_BYTES: usize = 128 * 1024;
const MAX_DISCOVERY_BODY_BYTES: usize = 16 * 1024 * 1024;
const MIN_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(15);
const DEFAULT_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(300);

const IN_FLIGHT_MASK: u32 = (1 << 30) - 1;
const HEALTHY_BIT: u32 = 1 << 30;
const JSON_VERIFIED_BIT: u32 = 1 << 31;

const METRIC_SHARDS: usize = 16;
static NEXT_THREAD_SLOT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static RNG_STATE: Cell<u64> = Cell::new(seed_rng());
    static METRIC_SLOT: usize = NEXT_THREAD_SLOT.fetch_add(1, Ordering::Relaxed) & (METRIC_SHARDS - 1);
}

fn seed_rng() -> u64 {
    let state = std::collections::hash_map::RandomState::new();
    let mut hasher = state.build_hasher();
    hasher.write_u64(0x9E37_79B9_7F4A_7C15);
    let s = hasher.finish();
    if s == 0 {
        0xDEAD_BEEF_CAFE_BABE
    } else {
        s
    }
}

/// Fast, zero-dependency thread-local SplitMix64 PRNG for non-cryptographic load balancing.
#[inline]
pub(crate) fn fast_random_u64() -> u64 {
    RNG_STATE.with(|cell| {
        let mut z = cell.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
        cell.set(z);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    })
}

/// Lemire's divisionless unbiased range mapping (~3 cycles, zero modulo bias).
#[inline]
pub(crate) fn fast_random_usize(upper: usize) -> usize {
    debug_assert!(upper > 0);
    (((fast_random_u64() as u128) * (upper as u128)) >> 64) as usize
}

#[repr(align(64))]
#[derive(Debug, Default)]
struct MetricShard {
    requests_total: AtomicU64,
    requests_failed: AtomicU64,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    requests_coalesced: AtomicU64,
    upstream_retries: AtomicU64,
    hedges_triggered: AtomicU64,
    health_checks_run: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MetricsSnapshot {
    pub requests_total: u64,
    pub requests_failed: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub requests_coalesced: u64,
    pub upstream_retries: u64,
    pub hedges_triggered: u64,
    pub health_checks_run: u64,
}

/// Per-thread striped atomic metrics eliminating cross-core MESI cache-line bouncing on hot paths.
#[derive(Debug)]
pub struct GatewayMetrics {
    shards: [MetricShard; METRIC_SHARDS],
}

impl Default for GatewayMetrics {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| MetricShard::default()),
        }
    }
}

impl GatewayMetrics {
    #[inline]
    fn shard(&self) -> &MetricShard {
        METRIC_SLOT.with(|&slot| &self.shards[slot])
    }

    #[inline]
    pub fn inc_requests_total(&self) {
        self.shard().requests_total.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_requests_failed(&self) {
        self.shard().requests_failed.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_cache_hits(&self) {
        self.shard().cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_cache_misses(&self) {
        self.shard().cache_misses.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_requests_coalesced(&self) {
        self.shard()
            .requests_coalesced
            .fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_upstream_retries(&self) {
        self.shard()
            .upstream_retries
            .fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_hedges_triggered(&self) {
        self.shard()
            .hedges_triggered
            .fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_health_checks_run(&self) {
        self.shard()
            .health_checks_run
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let mut s = MetricsSnapshot::default();
        for shard in &self.shards {
            s.requests_total += shard.requests_total.load(Ordering::Relaxed);
            s.requests_failed += shard.requests_failed.load(Ordering::Relaxed);
            s.cache_hits += shard.cache_hits.load(Ordering::Relaxed);
            s.cache_misses += shard.cache_misses.load(Ordering::Relaxed);
            s.requests_coalesced += shard.requests_coalesced.load(Ordering::Relaxed);
            s.upstream_retries += shard.upstream_retries.load(Ordering::Relaxed);
            s.hedges_triggered += shard.hedges_triggered.load(Ordering::Relaxed);
            s.health_checks_run += shard.health_checks_run.load(Ordering::Relaxed);
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// HTTP 429 Too Many Requests with optional Retry-After cooldown.
    RateLimited { retry_after: Option<Duration> },
    /// HTTP 403, 202/418 bot challenge, or invalid/HTML body when JSON was requested.
    JsonUnsupported,
    /// Network timeout, connection error, 5xx, oversized body, or truncated body.
    Transient,
}

/// Compact O(1) stack-allocated exclusion set (256-bit mask + overflow array for >256 instances).
#[derive(Default)]
pub struct ExcludedSet {
    bits: [u64; 4],
    overflow: [usize; 20],
    overflow_len: usize,
}

impl ExcludedSet {
    #[inline]
    pub fn insert(&mut self, idx: usize) {
        if idx < 256 {
            self.bits[idx >> 6] |= 1u64 << (idx & 63);
        } else if self.overflow_len < self.overflow.len()
            && !self.overflow[..self.overflow_len].contains(&idx)
        {
            self.overflow[self.overflow_len] = idx;
            self.overflow_len += 1;
        }
    }

    #[inline]
    pub fn contains(&self, idx: usize) -> bool {
        if idx < 256 {
            (self.bits[idx >> 6] & (1u64 << (idx & 63))) != 0
        } else {
            self.overflow[..self.overflow_len].contains(&idx)
        }
    }
}

#[repr(C, align(64))]
struct HotState {
    /// Bit-packed: bits 0..30 = in_flight, bit 30 = healthy, bit 31 = json_verified.
    state: AtomicU32,
    /// Smoothed EWMA latency in microseconds (0 = unmeasured).
    ewma_latency_us: AtomicU32,
    /// Monotonic ms since manager epoch when circuit closes (0 = closed).
    circuit_open_until_ms: AtomicU64,
}

#[repr(align(64))]
struct ColdStats {
    last_json_ok_ms: AtomicU64,
    consecutive_failures: AtomicU32,
    total_requests: AtomicU64,
    total_errors: AtomicU64,
}

/// Per-instance entry with dedicated cache lines separating read-only metadata, hot selection
/// atomics, and cold completion telemetry. Shared via `Arc` across pool refreshes so state is
/// never lost, torn, or double-counted.
pub struct InstanceEntry {
    pub url: Arc<str>,
    pub url_header: HeaderValue,
    base_search_url: Url,
    hot: HotState,
    cold: ColdStats,
}

impl InstanceEntry {
    fn new(url: String, seeded_latency_us: u64) -> Option<Self> {
        let search_prefix_str = format!("{}/search", url);
        let base_search_url = Url::parse(&search_prefix_str).ok()?;
        let url_header = HeaderValue::from_str(&url).ok()?;
        let seeded_u32 = seeded_latency_us.min(u32::MAX as u64) as u32;
        Some(Self {
            url: Arc::from(url),
            url_header,
            base_search_url,
            hot: HotState {
                state: AtomicU32::new(HEALTHY_BIT),
                ewma_latency_us: AtomicU32::new(seeded_u32),
                circuit_open_until_ms: AtomicU64::new(0),
            },
            cold: ColdStats {
                last_json_ok_ms: AtomicU64::new(0),
                consecutive_failures: AtomicU32::new(0),
                total_requests: AtomicU64::new(0),
                total_errors: AtomicU64::new(0),
            },
        })
    }

    #[inline]
    pub fn build_search_url(&self, canonical_query: &str) -> Url {
        let mut u = self.base_search_url.clone();
        u.set_query(Some(canonical_query));
        u
    }

    #[inline]
    pub fn is_healthy(&self) -> bool {
        (self.hot.state.load(Ordering::Relaxed) & HEALTHY_BIT) != 0
    }

    #[inline]
    pub fn is_json_verified(&self) -> bool {
        (self.hot.state.load(Ordering::Relaxed) & JSON_VERIFIED_BIT) != 0
    }

    #[inline]
    pub fn response_time_ms(&self) -> Option<u64> {
        let us = self.hot.ewma_latency_us.load(Ordering::Relaxed);
        if us == 0 {
            None
        } else {
            Some((us / 1_000) as u64)
        }
    }

    #[inline]
    pub fn ewma_latency_us(&self) -> u64 {
        self.hot.ewma_latency_us.load(Ordering::Relaxed) as u64
    }

    #[inline]
    pub fn in_flight(&self) -> u32 {
        self.hot.state.load(Ordering::Relaxed) & IN_FLIGHT_MASK
    }

    #[inline]
    pub fn consecutive_failures(&self) -> u32 {
        self.cold.consecutive_failures.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn total_requests(&self) -> u64 {
        self.cold.total_requests.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn total_errors(&self) -> u64 {
        self.cold.total_errors.load(Ordering::Relaxed)
    }

    #[inline]
    fn inc_in_flight(&self) {
        let prev = self.hot.state.fetch_add(1, Ordering::Relaxed);
        debug_assert!((prev & IN_FLIGHT_MASK) < IN_FLIGHT_MASK);
    }

    #[inline]
    fn dec_in_flight(&self) {
        let prev = self.hot.state.fetch_sub(1, Ordering::Relaxed);
        debug_assert!((prev & IN_FLIGHT_MASK) > 0);
    }

    /// Returns `Some(packed_state)` if eligible, lazily clearing expired circuit timers so future
    /// selections skip `clock_gettime`.
    #[inline]
    fn check_eligible(&self, now_ms: &mut Option<u64>, epoch: Instant) -> Option<u32> {
        let s = self.hot.state.load(Ordering::Relaxed);
        if (s & HEALTHY_BIT) == 0 {
            return None;
        }
        let open_until = self.hot.circuit_open_until_ms.load(Ordering::Relaxed);
        if open_until != 0 {
            let now = *now_ms.get_or_insert_with(|| epoch.elapsed().as_millis() as u64);
            if open_until > now {
                return None;
            }
            // Lazily reset expired circuit timestamp back to 0.
            let _ = self.hot.circuit_open_until_ms.compare_exchange(
                open_until,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        Some(s)
    }

    #[inline]
    fn peak_ewma_cost(&self, packed_state: u32, json_penalty_us: u64) -> u64 {
        let raw = self.hot.ewma_latency_us.load(Ordering::Relaxed) as u64;
        let base = if raw == 0 {
            DEFAULT_UNMEASURED_LATENCY_US
        } else {
            raw
        };
        let inflight = (packed_state & IN_FLIGHT_MASK) as u64;
        let unverified = ((packed_state & JSON_VERIFIED_BIT) == 0) as u64;
        base.saturating_mul(inflight + 1)
            .saturating_add(unverified * json_penalty_us)
    }

    /// Updates only EWMA latency (e.g. when a speculative hedge beats a stalled primary).
    #[inline]
    pub fn penalize_latency(&self, elapsed: Duration) -> bool {
        self.update_ewma(elapsed)
    }

    /// Updates EWMA latency (alpha = 0.3) and returns `true` if displayed `ms` changed.
    fn update_ewma(&self, elapsed: Duration) -> bool {
        let sample_us = (elapsed.as_micros().clamp(1, u32::MAX as u128)) as u32;
        let mut old = self.hot.ewma_latency_us.load(Ordering::Relaxed);
        loop {
            let updated = if old == 0 {
                sample_us
            } else {
                let v = ((old as u64) * 7 + (sample_us as u64) * 3) / 10;
                v.clamp(1, u32::MAX as u64) as u32
            };
            match self.hot.ewma_latency_us.compare_exchange_weak(
                old,
                updated,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return (old == 0) || (old / 1_000 != updated / 1_000),
                Err(actual) => old = actual,
            }
        }
    }

    /// Records a successful response. Returns `(health_flipped, ms_changed)`.
    fn record_success(&self, elapsed: Duration, json_ok: bool, now_ms: u64) -> (bool, bool) {
        self.cold.total_requests.fetch_add(1, Ordering::Relaxed);
        let ms_changed = self.update_ewma(elapsed);

        if json_ok {
            self.cold.last_json_ok_ms.store(now_ms, Ordering::Relaxed);
            self.cold.consecutive_failures.store(0, Ordering::Relaxed);
            self.hot.circuit_open_until_ms.store(0, Ordering::Relaxed);
            let prev = self
                .hot
                .state
                .fetch_or(HEALTHY_BIT | JSON_VERIFIED_BIT, Ordering::Relaxed);
            ((prev & HEALTHY_BIT) == 0, ms_changed)
        } else {
            // Non-JSON success (e.g. format=html) must NOT clear a JsonUnsupported unhealthy state
            // and must NOT refresh `last_json_ok_ms`.
            if self.is_healthy() {
                self.cold.consecutive_failures.store(0, Ordering::Relaxed);
                self.hot.circuit_open_until_ms.store(0, Ordering::Relaxed);
            }
            (false, ms_changed)
        }
    }

    /// Records a failure without polluting EWMA latency or shortening an existing longer cooldown.
    /// Returns `true` if `HEALTHY_BIT` flipped.
    fn record_failure(&self, kind: FailureKind, now_ms: u64) -> bool {
        self.cold.total_requests.fetch_add(1, Ordering::Relaxed);
        self.cold.total_errors.fetch_add(1, Ordering::Relaxed);
        let failures = self
            .cold
            .consecutive_failures
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);

        match kind {
            FailureKind::RateLimited { retry_after } => {
                let cooldown = retry_after
                    .unwrap_or(DEFAULT_RATE_LIMIT_COOLDOWN)
                    .clamp(MIN_RATE_LIMIT_COOLDOWN, MAX_RATE_LIMIT_COOLDOWN);
                self.hot.circuit_open_until_ms.fetch_max(
                    now_ms.saturating_add(cooldown.as_millis() as u64),
                    Ordering::Relaxed,
                );
                let flipped = if failures >= FAILURE_THRESHOLD {
                    (self.hot.state.fetch_and(!HEALTHY_BIT, Ordering::Relaxed) & HEALTHY_BIT) != 0
                } else {
                    false
                };
                debug!(
                    url = %self.url,
                    cooldown_secs = cooldown.as_secs(),
                    "Instance rate limited, opening circuit"
                );
                flipped
            }
            FailureKind::JsonUnsupported => {
                let shift = failures.saturating_sub(1).min(3);
                let backoff_secs = (300u64 << shift).min(1800);
                self.hot.circuit_open_until_ms.fetch_max(
                    now_ms.saturating_add(backoff_secs * 1_000),
                    Ordering::Relaxed,
                );
                let prev = self
                    .hot
                    .state
                    .fetch_and(!(HEALTHY_BIT | JSON_VERIFIED_BIT), Ordering::Relaxed);
                debug!(
                    url = %self.url,
                    backoff_secs,
                    "Instance does not serve valid JSON API, backing off"
                );
                (prev & HEALTHY_BIT) != 0
            }
            FailureKind::Transient => {
                let shift = failures.saturating_sub(1).min(5);
                let backoff_secs = (5u64 << shift).min(120);
                self.hot.circuit_open_until_ms.fetch_max(
                    now_ms.saturating_add(backoff_secs * 1_000),
                    Ordering::Relaxed,
                );
                if failures >= FAILURE_THRESHOLD {
                    let prev = self.hot.state.fetch_and(!HEALTHY_BIT, Ordering::Relaxed);
                    debug!(url = %self.url, failures, "Instance marked unhealthy");
                    (prev & HEALTHY_BIT) != 0
                } else {
                    false
                }
            }
        }
    }
}

#[repr(align(64))]
struct PaddedUsize(AtomicUsize);

#[repr(align(64))]
struct PaddedU64(AtomicU64);

/// Inline Copy snapshot for `/health` — avoids heap allocations and cross-core `Bytes` refcount
/// bouncing completely. Sized to 104 bytes so even two 20-digit `usize::MAX` counts fit safely.
#[derive(Clone, Copy)]
pub struct CachedHealth {
    version: u64,
    pub healthy: usize,
    pub total: usize,
    pub len: u8,
    pub buf: [u8; 104],
}

impl CachedHealth {
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }
}

pub struct InstancePool {
    entries: Box<[Arc<InstanceEntry>]>,
    cached_health: ArcSwapOption<CachedHealth>,
    cached_instances: ArcSwapOption<(u64, Bytes)>,
    rr_cursor: PaddedUsize,
    health_version: PaddedU64,
    instances_version: PaddedU64,
}

impl InstancePool {
    fn empty() -> Self {
        Self {
            entries: Box::new([]),
            cached_health: ArcSwapOption::empty(),
            cached_instances: ArcSwapOption::empty(),
            rr_cursor: PaddedUsize(AtomicUsize::new(0)),
            health_version: PaddedU64(AtomicU64::new(1)),
            instances_version: PaddedU64(AtomicU64::new(1)),
        }
    }

    fn from_entries(entries: Vec<Arc<InstanceEntry>>) -> Self {
        Self {
            entries: entries.into_boxed_slice(),
            cached_health: ArcSwapOption::empty(),
            cached_instances: ArcSwapOption::empty(),
            rr_cursor: PaddedUsize(AtomicUsize::new(0)),
            health_version: PaddedU64(AtomicU64::new(1)),
            instances_version: PaddedU64(AtomicU64::new(1)),
        }
    }

    #[inline]
    pub fn entries(&self) -> &[Arc<InstanceEntry>] {
        &self.entries
    }

    #[inline]
    pub fn total_count(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn bump_health_version(&self) {
        self.health_version.0.fetch_add(1, Ordering::Release);
        self.instances_version.0.fetch_add(1, Ordering::Release);
    }

    #[inline]
    pub fn bump_instances_version(&self) {
        self.instances_version.0.fetch_add(1, Ordering::Release);
    }

    /// Exact healthy count (impossible to underflow or exceed `total_count`).
    #[inline]
    pub fn healthy_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_healthy()).count()
    }

    /// Returns a version-consistent inline `/health` snapshot, using RCU to prevent stale
    /// overwrites. Keyed on `health_version` so 1ms latency wobbles NEVER invalidate `/health`.
    #[inline]
    pub fn health_snapshot(&self) -> CachedHealth {
        let ver = self.health_version.0.load(Ordering::Acquire);
        if let Some(cached) = self.cached_health.load().as_deref() {
            if cached.version == ver {
                return *cached;
            }
        }

        let healthy = self.healthy_count();
        let total = self.total_count();
        let status = if healthy > 0 { "healthy" } else { "unhealthy" };
        let mut buf = [0u8; 104];
        let mut pos = 0usize;

        let mut push = |slice: &[u8]| {
            let end = pos + slice.len();
            buf[pos..end].copy_from_slice(slice);
            pos = end;
        };

        let mut num = itoa::Buffer::new();
        push(b"{\"status\":\"");
        push(status.as_bytes());
        push(b"\",\"healthy_instances\":");
        push(num.format(healthy).as_bytes());
        push(b",\"total_instances\":");
        push(num.format(total).as_bytes());
        push(b"}");

        let snap = CachedHealth {
            version: ver,
            healthy,
            total,
            len: pos as u8,
            buf,
        };

        self.cached_health.rcu(|current| match current.as_deref() {
            Some(existing) if existing.version >= ver => current.clone(),
            _ => Some(Arc::new(snap)),
        });

        snap
    }

    /// Returns version-consistent sorted `/instances` JSON `Bytes` using RCU to prevent stale
    /// version regressions.
    pub fn instances_json_bytes(&self) -> Bytes {
        let ver = self.instances_version.0.load(Ordering::Acquire);
        if let Some(cached) = self.cached_instances.load().as_deref() {
            if cached.0 == ver {
                return cached.1.clone();
            }
        }

        let mut healthy: Vec<(&str, Option<u64>)> = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            if entry.is_healthy() {
                healthy.push((entry.url.as_ref(), entry.response_time_ms()));
            }
        }
        healthy.sort_unstable_by_key(|&(_, ms)| ms.unwrap_or(u64::MAX));

        let mut buf = BytesMut::with_capacity(healthy.len() * 64 + 2);
        let mut num = itoa::Buffer::new();
        buf.extend_from_slice(b"[");
        for (i, (url, ms)) in healthy.into_iter().enumerate() {
            if i > 0 {
                buf.extend_from_slice(b",");
            }
            buf.extend_from_slice(b"{\"url\":\"");
            write_json_escaped(&mut buf, url);
            buf.extend_from_slice(b"\",\"response_time_ms\":");
            match ms {
                Some(v) => buf.extend_from_slice(num.format(v).as_bytes()),
                None => buf.extend_from_slice(b"null"),
            }
            buf.extend_from_slice(b"}");
        }
        buf.extend_from_slice(b"]");
        let frozen = buf.freeze();

        self.cached_instances
            .rcu(|current| match current.as_deref() {
                Some(existing) if existing.0 >= ver => current.clone(),
                _ => Some(Arc::new((ver, frozen.clone()))),
            });

        frozen
    }
}

/// Handle to a selected instance with RAII `in_flight` accounting.
pub struct SelectedInstance {
    pool: Arc<InstancePool>,
    entry: Arc<InstanceEntry>,
    index: usize,
}

impl SelectedInstance {
    #[inline]
    pub fn index(&self) -> usize {
        self.index
    }

    #[inline]
    pub fn entry_arc(&self) -> &Arc<InstanceEntry> {
        &self.entry
    }

    #[inline]
    pub fn pool_arc(&self) -> &Arc<InstancePool> {
        &self.pool
    }

    #[inline]
    pub fn entry(&self) -> &InstanceEntry {
        &self.entry
    }

    #[inline]
    pub fn url(&self) -> &Arc<str> {
        &self.entry.url
    }

    #[inline]
    pub fn url_header(&self) -> &HeaderValue {
        &self.entry.url_header
    }

    #[inline]
    pub fn build_search_url(&self, canonical_query: &str) -> Url {
        self.entry.build_search_url(canonical_query)
    }
}

impl Drop for SelectedInstance {
    fn drop(&mut self) {
        self.entry.dec_in_flight();
    }
}

#[derive(Debug, Deserialize)]
struct SearxSpaceData {
    instances: HashMap<String, SearxInstanceInfo>,
}

#[derive(Debug, Deserialize)]
struct SearxInstanceInfo {
    /// Presence of `html` (non-null) indicates a web search instance.
    /// `IgnoredAny` skips allocating the massive HTML resources subtree!
    #[serde(default)]
    html: Option<IgnoredAny>,
    #[serde(default)]
    network_type: Option<String>,
    #[serde(default)]
    error: Option<IgnoredAny>,
    #[serde(default)]
    http: Option<SearxHttpInfo>,
    #[serde(default)]
    timing: Option<SearxTimingInfo>,
}

#[derive(Debug, Deserialize)]
struct SearxHttpInfo {
    #[serde(default)]
    status_code: Option<u16>,
    #[serde(default)]
    error: Option<IgnoredAny>,
}

#[derive(Debug, Deserialize)]
struct SearxTimingInfo {
    #[serde(default)]
    search: Option<SearxTimingBucket>,
    #[serde(default)]
    initial: Option<SearxTimingBucket>,
}

#[derive(Debug, Deserialize)]
struct SearxTimingBucket {
    #[serde(default)]
    all: Option<SearxTimingValue>,
}

#[derive(Debug, Deserialize)]
struct SearxTimingValue {
    #[serde(default)]
    value: Option<f64>,
}

pub struct InstanceManager {
    pool: ArcSwap<InstancePool>,
    refresh_lock: Mutex<()>,
    client: reqwest::Client,
    epoch: Instant,
    searx_space_url: String,
    custom_instances: Vec<String>,
    discover_public: bool,
    health_check_concurrency: usize,
    health_check_interval_ms: u64,
    pub metrics: GatewayMetrics,
}

impl InstanceManager {
    pub fn new(config: &Config, client: reqwest::Client) -> Self {
        let manager = Self {
            pool: ArcSwap::from_pointee(InstancePool::empty()),
            refresh_lock: Mutex::new(()),
            client,
            epoch: Instant::now(),
            searx_space_url: config.searx_space_url.clone(),
            custom_instances: config.custom_instances.clone(),
            discover_public: config.discover_public,
            health_check_concurrency: config.health_check_concurrency.max(1),
            health_check_interval_ms: config.health_check_interval.as_millis() as u64,
            metrics: GatewayMetrics::default(),
        };
        if !config.custom_instances.is_empty() {
            manager.set_instances(Vec::new());
        }
        manager
    }

    #[inline]
    pub fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Wait-free `arc-swap` guard for zero-atomic reads (`/health`, `/instances`, `/metrics`).
    #[inline]
    pub fn load_pool(&self) -> arc_swap::Guard<Arc<InstancePool>> {
        self.pool.load()
    }

    /// Clones `Arc<InstancePool>` for pinning across multi-attempt search failover.
    #[inline]
    pub fn pool_snapshot(&self) -> Arc<InstancePool> {
        self.pool.load_full()
    }

    #[inline]
    pub fn instance_count(&self) -> (usize, usize) {
        let pool = self.pool.load();
        let snap = pool.health_snapshot();
        (snap.healthy, snap.total)
    }

    /// Serialized pool update that **reuses existing `Arc<InstanceEntry>`** for surviving URLs so
    /// in-flight counts, health probes, circuit breakers, and EWMA latencies are never lost or torn.
    pub fn set_instances(&self, discovered: Vec<(String, u64)>) {
        let _guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        let old_pool = self.pool.load();
        let old_by_url: HashMap<&str, &Arc<InstanceEntry>> = old_pool
            .entries
            .iter()
            .map(|e| (e.url.as_ref(), e))
            .collect();

        let mut seen = HashSet::with_capacity(discovered.len() + self.custom_instances.len());
        let mut entries = Vec::with_capacity(discovered.len() + self.custom_instances.len());

        // Custom operator-configured instances take priority first.
        for custom in &self.custom_instances {
            let Some(clean) = normalize_custom_instance_url(custom) else {
                warn!(url = %custom, "Skipping invalid custom instance URL");
                continue;
            };
            if seen.insert(clean.clone()) {
                if let Some(existing) = old_by_url.get(clean.as_str()) {
                    entries.push(Arc::clone(existing));
                } else if let Some(entry) = InstanceEntry::new(clean, 0) {
                    entries.push(Arc::new(entry));
                }
            }
        }

        // Public discovered instances (strictly validated).
        for (url, seeded_us) in discovered {
            let Some(clean) = normalize_public_instance_url(&url) else {
                continue;
            };
            if seen.insert(clean.clone()) {
                if let Some(existing) = old_by_url.get(clean.as_str()) {
                    entries.push(Arc::clone(existing));
                } else if let Some(entry) = InstanceEntry::new(clean, seeded_us) {
                    entries.push(Arc::new(entry));
                }
            }
        }

        self.pool
            .store(Arc::new(InstancePool::from_entries(entries)));
    }

    pub async fn fetch_instances(&self) -> Result<usize> {
        if !self.discover_public {
            let (_, total) = self.instance_count();
            return Ok(total);
        }

        info!("Fetching instances from {}...", self.searx_space_url);
        let response = tokio::time::timeout(
            Duration::from_secs(10),
            self.client.get(&self.searx_space_url).send(),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Discovery request timed out"))??
        .error_for_status()?;

        let body = tokio::time::timeout(
            Duration::from_secs(10),
            read_body_capped(response, MAX_DISCOVERY_BODY_BYTES, None),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Discovery body read timed out"))?
        .map_err(|_| anyhow::anyhow!("Discovery response exceeded size cap or failed"))?;

        let data: SearxSpaceData = serde_json::from_slice(&body)?;
        let discovered = filter_searx_space_instances(data);
        let count = discovered.len();

        if count == 0 && !self.pool.load().entries.is_empty() {
            warn!("Discovery returned 0 usable instances; retaining previous instance pool");
            return Ok(self.pool.load().total_count());
        }

        self.set_instances(discovered);
        let (healthy, total) = self.instance_count();
        info!(
            "Instance pool refreshed: {} total ({} healthy)",
            total, healthy
        );
        Ok(total)
    }

    /// Convenience wrapper selecting from the current pool snapshot.
    pub fn select_instance(
        &self,
        strategy: LoadBalancingStrategy,
        excluded: &ExcludedSet,
        require_json: bool,
    ) -> Option<SelectedInstance> {
        let pool = self.pool.load_full();
        self.select_from_pool(&pool, strategy, excluded, require_json)
    }

    /// Lock-free, zero-allocation selection against a pinned `InstancePool` snapshot so retry and
    /// hedge exclusion indices never drift if a background discovery refresh swaps the pool.
    pub fn select_from_pool(
        &self,
        pool: &Arc<InstancePool>,
        strategy: LoadBalancingStrategy,
        excluded: &ExcludedSet,
        require_json: bool,
    ) -> Option<SelectedInstance> {
        let entries = pool.entries();
        let len = entries.len();
        if len == 0 {
            return None;
        }

        let mut now_ms: Option<u64> = None;

        let selected_idx = match strategy {
            LoadBalancingStrategy::RoundRobin => {
                let start = pool.rr_cursor.0.fetch_add(1, Ordering::Relaxed) % len;
                let mut found = None;
                for offset in 0..len {
                    let idx = (start + offset) % len;
                    if !excluded.contains(idx)
                        && entries[idx]
                            .check_eligible(&mut now_ms, self.epoch)
                            .is_some()
                    {
                        found = Some(idx);
                        break;
                    }
                }
                found
            }
            LoadBalancingStrategy::LatencyBased => {
                // Branchless Peak-EWMA top-2 scan with hoisted JSON preference penalty.
                let json_penalty = if require_json { 100_000 } else { 0 };
                let mut best1_idx = usize::MAX;
                let mut best1_cost = u64::MAX;
                let mut best2_idx = usize::MAX;
                let mut best2_cost = u64::MAX;

                for (idx, entry) in entries.iter().enumerate() {
                    if excluded.contains(idx) {
                        continue;
                    }
                    let Some(packed) = entry.check_eligible(&mut now_ms, self.epoch) else {
                        continue;
                    };
                    let cost = entry.peak_ewma_cost(packed, json_penalty);
                    if cost < best1_cost {
                        best2_idx = best1_idx;
                        best2_cost = best1_cost;
                        best1_idx = idx;
                        best1_cost = cost;
                    } else if cost < best2_cost {
                        best2_idx = idx;
                        best2_cost = cost;
                    }
                }

                if best1_idx == usize::MAX {
                    None
                } else if best2_idx != usize::MAX
                    && best2_cost <= best1_cost.saturating_add(best1_cost / 4)
                {
                    if (fast_random_u64() & 1) == 0 {
                        Some(best1_idx)
                    } else {
                        Some(best2_idx)
                    }
                } else {
                    Some(best1_idx)
                }
            }
            LoadBalancingStrategy::Random => {
                // Zero-alloc stack fast path (<=128) + mathematically exact uniform reservoir
                // sampling for >128 eligible instances.
                let mut stack_buf = [0usize; 128];
                let mut count = 0usize;
                let mut tail_chosen = 0usize;

                for (idx, entry) in entries.iter().enumerate() {
                    if excluded.contains(idx)
                        || entry.check_eligible(&mut now_ms, self.epoch).is_none()
                    {
                        continue;
                    }
                    if count < stack_buf.len() {
                        stack_buf[count] = idx;
                    } else {
                        let tail_n = count - stack_buf.len() + 1;
                        if fast_random_usize(tail_n) == 0 {
                            tail_chosen = idx;
                        }
                    }
                    count += 1;
                }

                if count == 0 {
                    None
                } else if count <= stack_buf.len() {
                    Some(stack_buf[fast_random_usize(count)])
                } else {
                    let pick = fast_random_usize(count);
                    if pick < stack_buf.len() {
                        Some(stack_buf[pick])
                    } else {
                        Some(tail_chosen)
                    }
                }
            }
        };

        let idx = match selected_idx {
            Some(i) => i,
            None => {
                debug!("No eligible healthy instances available");
                return None;
            }
        };

        let entry = Arc::clone(&entries[idx]);
        entry.inc_in_flight();
        Some(SelectedInstance {
            pool: Arc::clone(pool),
            entry,
            index: idx,
        })
    }

    #[inline]
    pub fn record_success(&self, selected: &SelectedInstance, elapsed: Duration, json_ok: bool) {
        let now_ms = self.now_ms();
        let (health_flipped, ms_changed) = selected.entry.record_success(elapsed, json_ok, now_ms);
        if health_flipped {
            selected.pool.bump_health_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, &selected.pool) {
                current.bump_health_version();
            }
        } else if ms_changed {
            selected.pool.bump_instances_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, &selected.pool) {
                current.bump_instances_version();
            }
        }
    }

    #[inline]
    pub fn record_failure(&self, selected: &SelectedInstance, kind: FailureKind) {
        let now_ms = self.now_ms();
        if selected.entry.record_failure(kind, now_ms) {
            selected.pool.bump_health_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, &selected.pool) {
                current.bump_health_version();
            }
        }
    }

    /// Teaches Peak-EWMA that a stalled primary lost a hedge race and invalidates `/instances`
    /// across both the pinned pool and any newer swapped pool.
    #[inline]
    pub fn penalize_latency(
        &self,
        entry: &InstanceEntry,
        pool: &Arc<InstancePool>,
        elapsed: Duration,
    ) {
        if entry.penalize_latency(elapsed) {
            pool.bump_instances_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, pool) {
                current.bump_instances_version();
            }
        }
    }

    /// Runs bounded-concurrency health checks across instances whose backoff has elapsed,
    /// passively skipping healthy JSON-verified instances that succeeded on live traffic recently.
    pub async fn health_check(&self, timeout: Duration) {
        let pool = self.pool.load_full();
        if pool.entries.is_empty() {
            return;
        }

        self.metrics.inc_health_checks_run();

        let passive_fresh_ms = self.health_check_interval_ms / 2;
        let now_ms = self.now_ms();
        let sem = Arc::new(Semaphore::new(self.health_check_concurrency));
        let mut join_set = JoinSet::new();
        let mut scheduled = 0usize;

        for entry in pool.entries.iter() {
            // Respect circuit breaker backoff so we don't spam rate-limited/403 servers.
            let open_until = entry.hot.circuit_open_until_ms.load(Ordering::Relaxed);
            if open_until > now_ms {
                continue;
            }

            // Passive health check skip: already verified via live JSON search recently.
            if passive_fresh_ms > 0 && entry.is_healthy() && entry.is_json_verified() {
                let last_ok = entry.cold.last_json_ok_ms.load(Ordering::Relaxed);
                if last_ok > 0 && now_ms.saturating_sub(last_ok) < passive_fresh_ms {
                    continue;
                }
            }

            scheduled += 1;
            let sem = sem.clone();
            let entry = Arc::clone(entry);
            let client = self.client.clone();
            let epoch = self.epoch;

            join_set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (false, false);
                };

                // Re-check circuit backoff after waiting in semaphore queue.
                let start_ms = epoch.elapsed().as_millis() as u64;
                if entry.hot.circuit_open_until_ms.load(Ordering::Relaxed) > start_ms {
                    return (false, false);
                }

                let probe_url = entry.build_search_url("format=json&q=test");
                let start = Instant::now();
                let res = tokio::time::timeout(timeout, probe_instance(&client, probe_url)).await;

                let done_ms = epoch.elapsed().as_millis() as u64;
                match res {
                    Ok(Ok(())) => {
                        let elapsed = start.elapsed();
                        let (health_flipped, ms_changed) =
                            entry.record_success(elapsed, true, done_ms);
                        debug!(
                            url = %entry.url,
                            latency_ms = elapsed.as_millis(),
                            "Health check passed"
                        );
                        (health_flipped, ms_changed)
                    }
                    Ok(Err(kind)) => {
                        let flipped = entry.record_failure(kind, done_ms);
                        debug!(url = %entry.url, ?kind, "Health check failed");
                        (flipped, false)
                    }
                    Err(_) => {
                        let flipped = entry.record_failure(FailureKind::Transient, done_ms);
                        debug!(url = %entry.url, "Health check timed out");
                        (flipped, false)
                    }
                }
            });
        }

        let mut any_health_flipped = false;
        let mut any_ms_changed = false;
        while let Some(res) = join_set.join_next().await {
            if let Ok((hf, mc)) = res {
                any_health_flipped |= hf;
                any_ms_changed |= mc;
            }
        }

        if any_health_flipped {
            pool.bump_health_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, &pool) {
                current.bump_health_version();
            }
        } else if any_ms_changed {
            pool.bump_instances_version();
            let current = self.pool.load();
            if !Arc::ptr_eq(&current, &pool) {
                current.bump_instances_version();
            }
        }

        let (healthy, total) = self.instance_count();
        debug!(scheduled, healthy, total, "Health check cycle complete");
    }
}

pub type FirstChunkValidator = fn(&[u8]) -> std::result::Result<(), FailureKind>;

/// Streams a response body chunk-by-chunk enforcing a strict byte ceiling (prevents chunked and
/// gzip-bomb OOMs), with zero-copy single-chunk fast path and optional packet-1 validation.
pub async fn read_body_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
    validate_first_chunk: Option<FirstChunkValidator>,
) -> std::result::Result<Bytes, FailureKind> {
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            return Err(FailureKind::Transient);
        }
    }

    let mut first_chunk: Option<Bytes> = None;
    let mut validated = validate_first_chunk.is_none();
    let mut buf: Option<BytesMut> = None;

    while let Some(chunk) = response.chunk().await.map_err(|_| FailureKind::Transient)? {
        if chunk.is_empty() {
            continue;
        }

        if !validated {
            if let Some(validator) = validate_first_chunk {
                if chunk.iter().any(|b| !b.is_ascii_whitespace()) {
                    validator(&chunk)?;
                    validated = true;
                }
            }
        }

        if let Some(ref mut acc) = buf {
            if acc.len().saturating_add(chunk.len()) > max_bytes {
                return Err(FailureKind::Transient);
            }
            acc.extend_from_slice(&chunk);
        } else if let Some(prev) = first_chunk.take() {
            let combined = prev.len().saturating_add(chunk.len());
            if combined > max_bytes {
                return Err(FailureKind::Transient);
            }
            let cap = response
                .content_length()
                .and_then(|l| usize::try_from(l).ok())
                .map(|l| l.min(max_bytes).max(combined))
                .unwrap_or_else(|| combined.saturating_mul(2).min(max_bytes));
            let mut acc = BytesMut::with_capacity(cap);
            acc.extend_from_slice(&prev);
            acc.extend_from_slice(&chunk);
            buf = Some(acc);
        } else {
            if chunk.len() > max_bytes {
                return Err(FailureKind::Transient);
            }
            first_chunk = Some(chunk);
        }
    }

    if let Some(acc) = buf {
        Ok(acc.freeze())
    } else if let Some(single) = first_chunk {
        Ok(single)
    } else {
        Ok(Bytes::new())
    }
}

#[inline]
pub fn validate_json_first_chunk(chunk: &[u8]) -> std::result::Result<(), FailureKind> {
    match chunk.iter().copied().find(|b| !b.is_ascii_whitespace()) {
        Some(b'{') | Some(b'[') => Ok(()),
        _ => Err(FailureKind::JsonUnsupported),
    }
}

async fn probe_instance(
    client: &reqwest::Client,
    url: Url,
) -> std::result::Result<(), FailureKind> {
    static ACCEPT_JSON: HeaderValue = HeaderValue::from_static("application/json");
    let response = client
        .get(url)
        .header(ACCEPT, ACCEPT_JSON.clone())
        .send()
        .await
        .map_err(|_| FailureKind::Transient)?;

    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = parse_retry_after(response.headers());
        return Err(FailureKind::RateLimited { retry_after });
    }
    if status == StatusCode::FORBIDDEN
        || status == StatusCode::ACCEPTED
        || status == StatusCode::IM_A_TEAPOT
    {
        return Err(FailureKind::JsonUnsupported);
    }
    if status != StatusCode::OK {
        return Err(FailureKind::Transient);
    }

    if is_html_content_type(response.headers()) {
        return Err(FailureKind::JsonUnsupported);
    }

    let body = read_body_capped(
        response,
        MAX_HEALTH_BODY_BYTES,
        Some(validate_json_first_chunk),
    )
    .await?;

    if is_valid_searxng_json(&body) {
        Ok(())
    } else {
        Err(FailureKind::JsonUnsupported)
    }
}

/// Zero-allocation ASCII case-insensitive check for `text/html` in `Content-Type`.
#[inline]
pub fn is_html_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .is_some_and(|v| contains_ascii_ignore_case(v.as_bytes(), b"text/html"))
}

#[inline]
pub fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

/// Validates that `body` is syntactically valid JSON starting with `{` or `[` and not a bare
/// `{"error": ...}` payload lacking `"results"`.
pub fn is_valid_searxng_json(body: &[u8]) -> bool {
    let first = body.iter().copied().find(|b| !b.is_ascii_whitespace());
    if !matches!(first, Some(b'{') | Some(b'[')) {
        return false;
    }
    if serde_json::from_slice::<IgnoredAny>(body).is_err() {
        return false;
    }
    if first == Some(b'{')
        && contains_ascii_ignore_case(body, b"\"error\"")
        && !contains_ascii_ignore_case(body, b"\"results\"")
    {
        return false;
    }
    true
}

/// Parses numeric `Retry-After` delay-seconds from HTTP response headers.
pub fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    let secs = raw.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs))
}

fn filter_searx_space_instances(data: SearxSpaceData) -> Vec<(String, u64)> {
    let mut result = Vec::with_capacity(data.instances.len());
    for (url, info) in data.instances {
        if info.html.is_none() || info.error.is_some() {
            continue;
        }
        if let Some(ref net) = info.network_type {
            if !net.eq_ignore_ascii_case("normal") {
                continue;
            }
        }
        if let Some(ref http) = info.http {
            if http.error.is_some() {
                continue;
            }
            if let Some(code) = http.status_code {
                if code != 200 {
                    continue;
                }
            }
        }
        let Some(clean) = normalize_public_instance_url(&url) else {
            continue;
        };
        let seeded_us = extract_seeded_latency_us(info.timing.as_ref());
        result.push((clean, seeded_us));
    }
    result
}

fn extract_seeded_latency_us(timing: Option<&SearxTimingInfo>) -> u64 {
    let Some(t) = timing else {
        return 0;
    };
    let secs = t
        .search
        .as_ref()
        .and_then(|s| s.all.as_ref())
        .and_then(|a| a.value)
        .or_else(|| {
            t.initial
                .as_ref()
                .and_then(|i| i.all.as_ref())
                .and_then(|a| a.value)
        });
    match secs {
        Some(s) if s.is_finite() && s > 0.0 && s < 60.0 => (s * 1_000_000.0) as u64,
        _ => 0,
    }
}

/// Strictly validates a public discovered instance URL using RFC-compliant `url::Url::parse`:
/// requires HTTPS, rejects userinfo/query/fragment/control chars, rejects `.onion`/`.i2p`/`localhost`,
/// and rejects non-global IP literals (SSRF defense).
pub fn normalize_public_instance_url(raw: &str) -> Option<String> {
    normalize_instance_url(raw, true)
}

/// Validates an explicit operator-configured custom instance URL (`BEAMXNG_INSTANCES`):
/// allows HTTP or HTTPS and loopback/private hosts (e.g. `http://127.0.0.1:8888`, `http://searxng:8080`),
/// while still rejecting userinfo credentials, query/fragment, control chars, and `.onion`/`.i2p`.
pub fn normalize_custom_instance_url(raw: &str) -> Option<String> {
    normalize_instance_url(raw, false)
}

fn normalize_instance_url(raw: &str, public_only: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme();
    if public_only {
        if scheme != "https" {
            return None;
        }
    } else if scheme != "https" && scheme != "http" {
        return None;
    }

    // Reject embedded credentials (`user:pass@`), query strings, and fragments.
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }

    match parsed.host()? {
        Host::Domain(domain) => {
            let d = domain.trim_end_matches('.').to_ascii_lowercase();
            if d.is_empty() || d.ends_with(".onion") || d.ends_with(".i2p") {
                return None;
            }
            if public_only
                && (d == "localhost"
                    || d.ends_with(".localhost")
                    || d.ends_with(".local")
                    || d.ends_with(".internal"))
            {
                return None;
            }
        }
        Host::Ipv4(v4) => {
            if public_only && !is_global_ip(IpAddr::V4(v4)) {
                return None;
            }
        }
        Host::Ipv6(v6) => {
            if public_only && !is_global_ip(IpAddr::V6(v6)) {
                return None;
            }
        }
    }

    let clean = parsed.as_str().trim_end_matches('/').to_string();
    // Ensure valid HTTP header value too.
    HeaderValue::from_str(&clean).ok()?;
    Some(clean)
}

/// Extracts lowercased hostnames from custom instance URLs so the caching DNS resolver allows
/// private/loopback resolution ONLY for explicitly configured custom hosts.
pub fn extract_custom_hosts(custom_instances: &[String]) -> HashSet<String> {
    let mut hosts = HashSet::new();
    for raw in custom_instances {
        if let Some(clean) = normalize_custom_instance_url(raw) {
            if let Ok(parsed) = Url::parse(&clean) {
                if let Some(host) = parsed.host_str() {
                    hosts.insert(
                        host.trim_matches(|c| c == '[' || c == ']')
                            .to_ascii_lowercase(),
                    );
                }
            }
        }
    }
    hosts
}

pub fn write_json_escaped(buf: &mut BytesMut, s: &str) {
    if !s.bytes().any(|b| b == b'"' || b == b'\\' || b < 0x20) {
        buf.extend_from_slice(s.as_bytes());
        return;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in s.as_bytes() {
        match b {
            b'"' => buf.extend_from_slice(b"\\\""),
            b'\\' => buf.extend_from_slice(b"\\\\"),
            b'\n' => buf.extend_from_slice(b"\\n"),
            b'\r' => buf.extend_from_slice(b"\\r"),
            b'\t' => buf.extend_from_slice(b"\\t"),
            0x00..=0x1f => {
                buf.extend_from_slice(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 0x0f) as usize],
                ]);
            }
            _ => buf.extend_from_slice(&[b]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_manager(urls: &[&str]) -> InstanceManager {
        let cfg = Config {
            custom_instances: urls.iter().map(|s| (*s).to_string()).collect(),
            discover_public: false,
            ..Config::default()
        };
        let client = reqwest::Client::new();
        InstanceManager::new(&cfg, client)
    }

    #[test]
    fn filters_onion_i2p_http_private_and_errors_from_searx_space_json() {
        let raw = r#"{
            "instances": {
                "https://good.example.com/": {
                    "network_type": "normal",
                    "html": {"resources": {"css": {}}},
                    "error": null,
                    "http": {"status_code": 200, "error": null},
                    "timing": {"search": {"all": {"value": 0.25}}}
                },
                "https://fallback-timing.example.com/": {
                    "network_type": "normal",
                    "html": {},
                    "timing": {"initial": {"all": {"value": 0.42}}}
                },
                "http://plaintext.example.com/": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "https://127.0.0.1/": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "https://169.254.169.254/": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "http://abc123.onion/": {
                    "network_type": "tor",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "https://fake-onion.onion./": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "https://good.com:80@evil.onion/": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 200}
                },
                "https://broken.example.com/": {
                    "network_type": "normal",
                    "html": {},
                    "http": {"status_code": 502, "error": null}
                },
                "https://errored.example.com/": {
                    "network_type": "normal",
                    "html": {},
                    "error": "timeout"
                },
                "https://nohtml.example.com/": {
                    "network_type": "normal",
                    "html": null,
                    "http": {"status_code": 200}
                }
            }
        }"#;
        let parsed: SearxSpaceData = serde_json::from_str(raw).unwrap();
        let mut filtered = filter_searx_space_instances(parsed);
        filtered.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(filtered.len(), 2);
        assert_eq!(
            filtered[0],
            ("https://fallback-timing.example.com".to_string(), 420_000)
        );
        assert_eq!(
            filtered[1],
            ("https://good.example.com".to_string(), 250_000)
        );
    }

    #[test]
    fn set_instances_reuses_arc_preserving_state_across_pool_swaps() {
        let mgr = test_manager(&["https://a.example", "https://b.example"]);
        let empty = ExcludedSet::default();

        let sel_a = mgr
            .select_instance(LoadBalancingStrategy::RoundRobin, &empty, true)
            .unwrap();
        mgr.record_success(&sel_a, Duration::from_millis(120), true);

        let sel_b = mgr
            .select_instance(LoadBalancingStrategy::RoundRobin, &empty, true)
            .unwrap();
        // Hold sel_a in-flight across a pool swap!
        mgr.set_instances(vec![
            ("https://a.example".to_string(), 900_000),
            ("https://b.example".to_string(), 100_000),
            ("https://c.example".to_string(), 300_000),
        ]);

        // Record failure on sel_b from the OLD pool after swap — Arc reuse preserves it!
        mgr.record_failure(&sel_b, FailureKind::JsonUnsupported);
        drop(sel_b);

        let pool = mgr.pool_snapshot();
        let a = pool
            .entries()
            .iter()
            .find(|e| e.url.as_ref() == "https://a.example")
            .unwrap();
        let b = pool
            .entries()
            .iter()
            .find(|e| e.url.as_ref() == "https://b.example")
            .unwrap();
        let c = pool
            .entries()
            .iter()
            .find(|e| e.url.as_ref() == "https://c.example")
            .unwrap();

        assert_eq!(a.in_flight(), 1);
        drop(sel_a);
        assert_eq!(a.in_flight(), 0);

        assert_eq!(a.response_time_ms(), Some(120));
        assert!(a.is_healthy());
        assert!(a.is_json_verified());
        assert!(!b.is_healthy());
        assert_eq!(c.response_time_ms(), Some(300));
        assert!(c.is_healthy());
        assert_eq!(mgr.instance_count(), (2, 3));
    }

    #[test]
    fn random_reservoir_over_128_never_returns_unhealthy_or_excluded_index_zero() {
        let urls: Vec<String> = (0..160)
            .map(|i| format!("https://s{}.example.com", i))
            .collect();
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        let mgr = test_manager(&refs);

        // Mark index 0 unhealthy and exclude index 1
        let pool = mgr.pool_snapshot();
        pool.entries()[0].record_failure(FailureKind::JsonUnsupported, mgr.now_ms());
        let mut excluded = ExcludedSet::default();
        excluded.insert(1);

        let mut saw_tail = false;
        for _ in 0..2000 {
            let sel = mgr
                .select_from_pool(&pool, LoadBalancingStrategy::Random, &excluded, true)
                .unwrap();
            assert_ne!(sel.index(), 0, "must never pick unhealthy index 0");
            assert_ne!(sel.index(), 1, "must never pick excluded index 1");
            if sel.index() >= 128 {
                saw_tail = true;
            }
        }
        assert!(saw_tail, "reservoir must sample indices >= 128");
    }

    #[test]
    fn failure_never_pollutes_ewma_and_non_json_success_does_not_clear_json_unsupported() {
        let mgr = test_manager(&["https://fast-broken.example", "https://steady.example"]);
        let empty = ExcludedSet::default();
        let s1 = mgr
            .select_instance(LoadBalancingStrategy::RoundRobin, &empty, true)
            .unwrap();
        let idx1 = s1.index();

        mgr.record_failure(&s1, FailureKind::JsonUnsupported);
        assert_eq!(s1.entry().response_time_ms(), None);
        assert!(!s1.entry().is_healthy());

        // Non-JSON (format=html) success must NOT revive a JsonUnsupported instance
        mgr.record_success(&s1, Duration::from_millis(50), false);
        assert!(!s1.entry().is_healthy());
        drop(s1);

        let mut excl = ExcludedSet::default();
        excl.insert(idx1);
        let s2 = mgr
            .select_instance(LoadBalancingStrategy::LatencyBased, &excl, true)
            .unwrap();
        assert_ne!(s2.index(), idx1);
    }

    #[test]
    fn ewma_math_and_peak_ewma_in_flight_balancing() {
        let mgr = test_manager(&["https://a.example", "https://b.example"]);
        let empty = ExcludedSet::default();
        let s_a = mgr
            .select_instance(LoadBalancingStrategy::RoundRobin, &empty, true)
            .unwrap();
        let idx_a = s_a.index();
        mgr.record_success(&s_a, Duration::from_millis(100), true);
        assert_eq!(s_a.entry().ewma_latency_us(), 100_000);
        mgr.record_success(&s_a, Duration::from_millis(200), true);
        // 70% * 100_000 + 30% * 200_000 = 130_000
        assert_eq!(s_a.entry().ewma_latency_us(), 130_000);
        drop(s_a);

        let s_b = mgr
            .select_instance(LoadBalancingStrategy::RoundRobin, &empty, true)
            .unwrap();
        mgr.record_success(&s_b, Duration::from_millis(150), true);
        drop(s_b);

        let mut excl_b = ExcludedSet::default();
        excl_b.insert(1);
        let hold1 = mgr
            .select_instance(LoadBalancingStrategy::LatencyBased, &excl_b, true)
            .unwrap();
        let hold2 = mgr
            .select_instance(LoadBalancingStrategy::LatencyBased, &excl_b, true)
            .unwrap();
        assert_eq!(hold1.entry().in_flight(), 2);

        // A has cost 130ms * 3 = 390ms > B's 150ms -> picks B
        let picked = mgr
            .select_instance(LoadBalancingStrategy::LatencyBased, &empty, true)
            .unwrap();
        assert_ne!(picked.index(), idx_a);

        drop(hold1);
        drop(hold2);
        drop(picked);
        assert_eq!(mgr.pool_snapshot().entries()[idx_a].in_flight(), 0);
    }

    #[test]
    fn url_validation_blocks_ssrf_userinfo_query_onion_and_allows_custom_local() {
        assert!(normalize_public_instance_url("https://search.example.com/").is_some());
        assert!(normalize_public_instance_url("http://search.example.com").is_none());
        assert!(normalize_public_instance_url("https://127.0.0.1:8080").is_none());
        assert!(normalize_public_instance_url("https://localhost:8080").is_none());
        assert!(normalize_public_instance_url("https://169.254.169.254").is_none());
        assert!(normalize_public_instance_url("https://good.com:80@evil.onion").is_none());
        assert!(normalize_public_instance_url("https://evil.onion.").is_none());
        assert!(normalize_public_instance_url("https://example.com?x=1").is_none());
        assert!(normalize_public_instance_url("https://user:pass@example.com").is_none());
        assert!(normalize_public_instance_url("https://example.com\r\nX:1").is_none());

        assert_eq!(
            normalize_custom_instance_url("http://127.0.0.1:8888/").as_deref(),
            Some("http://127.0.0.1:8888")
        );
        assert_eq!(
            normalize_custom_instance_url("http://[::1]:8888/").as_deref(),
            Some("http://[::1]:8888")
        );
        assert!(normalize_custom_instance_url("http://abc.onion").is_none());
        assert!(normalize_custom_instance_url("https://user:pass@127.0.0.1:8888").is_none());
    }

    #[test]
    fn strict_json_validation_rejects_malformed_html_and_bare_error_objects() {
        assert!(is_valid_searxng_json(br#"{"query":"rust","results":[]}"#));
        assert!(is_valid_searxng_json(b"  [1, 2, 3]"));
        assert!(!is_valid_searxng_json(b"<!doctype html><html>"));
        assert!(!is_valid_searxng_json(b"{truncated"));
        assert!(!is_valid_searxng_json(br#"{"error":"rate limited"}"#));
        assert!(!is_valid_searxng_json(b"null"));
        assert!(!is_valid_searxng_json(b"   "));
    }

    #[test]
    fn parse_retry_after_and_json_escaping() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert_eq!(parse_retry_after(&headers), None);
        headers.insert(reqwest::header::RETRY_AFTER, " 45 ".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(45)));
        headers.insert(reqwest::header::RETRY_AFTER, "invalid".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), None);

        let mut buf = BytesMut::new();
        write_json_escaped(&mut buf, "a\"b\\c\n\x01");
        assert_eq!(&buf[..], br#"a\"b\\c\n\u0001"#);
    }

    #[test]
    fn circuit_breaker_cooldown_clamping_and_lazy_expiry_recovery() {
        let mgr = test_manager(&["https://a.example"]);
        let pool = mgr.pool_snapshot();
        let entry = &pool.entries()[0];

        // 1. Rate-limit cooldown clamps below 15s -> 15s and above 300s -> 300s
        let now = mgr.now_ms();
        entry.record_failure(
            FailureKind::RateLimited {
                retry_after: Some(Duration::from_secs(2)),
            },
            now,
        );
        let open1 = entry.hot.circuit_open_until_ms.load(Ordering::Relaxed);
        assert!(open1 >= now + 15_000 && open1 <= now + 15_100);
        assert!(entry.is_healthy()); // Still healthy on failure 1

        entry.record_failure(
            FailureKind::RateLimited {
                retry_after: Some(Duration::from_secs(9999)),
            },
            now,
        );
        let open2 = entry.hot.circuit_open_until_ms.load(Ordering::Relaxed);
        assert!(open2 >= now + 300_000 && open2 <= now + 300_100);

        // Ineligible while circuit is open
        let empty = ExcludedSet::default();
        assert!(mgr
            .select_from_pool(&pool, LoadBalancingStrategy::RoundRobin, &empty, true)
            .is_none());

        // Simulate expired cooldown timestamp in the past -> lazy clear restores eligibility
        entry.hot.circuit_open_until_ms.store(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(5));
        let sel = mgr
            .select_from_pool(&pool, LoadBalancingStrategy::RoundRobin, &empty, true)
            .expect("expired circuit must lazily clear and become eligible");
        assert_eq!(entry.hot.circuit_open_until_ms.load(Ordering::Relaxed), 0);
        drop(sel);

        // 3rd failure marks instance unhealthy
        entry.record_failure(FailureKind::Transient, mgr.now_ms());
        assert!(!entry.is_healthy());
    }

    #[test]
    fn excluded_set_overflow_and_all_strategies_empty_or_all_excluded() {
        let mut ex = ExcludedSet::default();
        for i in 256..285 {
            ex.insert(i);
        }
        assert!(ex.contains(256));
        assert!(ex.contains(275)); // 20 overflow slots: 256..276
        assert!(!ex.contains(0));

        // Empty pool returns None for all strategies
        let empty_mgr = test_manager(&[]);
        for strat in [
            LoadBalancingStrategy::RoundRobin,
            LoadBalancingStrategy::LatencyBased,
            LoadBalancingStrategy::Random,
        ] {
            assert!(empty_mgr
                .select_instance(strat, &ExcludedSet::default(), true)
                .is_none());
        }

        // Single instance excluded returns None for all strategies; unexcluded works for Random <=128
        let one = test_manager(&["https://only.example"]);
        let mut excl0 = ExcludedSet::default();
        excl0.insert(0);
        for strat in [
            LoadBalancingStrategy::RoundRobin,
            LoadBalancingStrategy::LatencyBased,
            LoadBalancingStrategy::Random,
        ] {
            assert!(one.select_instance(strat, &excl0, true).is_none());
            assert!(one
                .select_instance(strat, &ExcludedSet::default(), true)
                .is_some());
        }
    }

    #[test]
    fn backoff_escalation_fetch_max_and_extended_url_normalization() {
        let mgr = test_manager(&["https://backoff.example"]);
        let pool = mgr.pool_snapshot();
        let entry = &pool.entries()[0];
        let now = mgr.now_ms();

        // JsonUnsupported sets 300s backoff; concurrent Transient (5-10s) must NOT shorten it!
        entry.record_failure(FailureKind::JsonUnsupported, now);
        let long_open = entry.hot.circuit_open_until_ms.load(Ordering::Relaxed);
        assert!(long_open >= now + 300_000);
        entry.record_failure(FailureKind::Transient, now);
        assert_eq!(
            entry.hot.circuit_open_until_ms.load(Ordering::Relaxed),
            long_open
        );

        // RateLimited with None defaults to 60s
        let mgr2 = test_manager(&["https://rl.example"]);
        let pool2 = mgr2.pool_snapshot();
        let e2 = &pool2.entries()[0];
        let t0 = mgr2.now_ms();
        e2.record_failure(FailureKind::RateLimited { retry_after: None }, t0);
        let rl_open = e2.hot.circuit_open_until_ms.load(Ordering::Relaxed);
        assert!(rl_open >= t0 + 60_000 && rl_open <= t0 + 60_200);

        // Extended URL checks
        assert!(normalize_public_instance_url("https://search.i2p").is_none());
        assert!(normalize_public_instance_url("https://box.local").is_none());
        assert!(normalize_public_instance_url("https://svc.internal").is_none());
        assert!(normalize_public_instance_url("https://example.com#frag").is_none());
        assert!(normalize_public_instance_url("ftp://example.com").is_none());
        assert!(normalize_public_instance_url("https://[2606:4700:4700::1111]").is_some());
        assert!(normalize_public_instance_url("https://[64:ff9b::169.254.169.254]").is_none());

        let hosts = extract_custom_hosts(&[
            "http://[::1]:8888/".to_string(),
            "http://MyHost.Local:8080".to_string(),
        ]);
        assert!(hosts.contains("::1"));
        assert!(hosts.contains("myhost.local"));
    }
}
