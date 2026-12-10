use bytes::Bytes;
use http::{HeaderValue, StatusCode};
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const NUM_SHARDS: usize = 64;
const MAX_SINGLE_ENTRY_BYTES: usize = 512 * 1024; // 512 KiB max cached body
const MAX_CACHE_KEY_BYTES: usize = 2048;

static HASH_SEED: OnceLock<u64> = OnceLock::new();

#[inline]
fn process_seed() -> u64 {
    *HASH_SEED.get_or_init(|| {
        let state = std::collections::hash_map::RandomState::new();
        let mut h = state.build_hasher();
        h.write_u64(0x9E37_79B9_7F4A_7C15);
        h.finish() | 1
    })
}

/// Fast per-process randomly seeded 64-bit hash accumulator (finalized once in `finish` / `shard_index`).
#[inline]
fn mix_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    h ^= (bytes.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let v = u64::from_ne_bytes(chunk.try_into().unwrap());
        h = (h ^ v).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = h.rotate_left(27);
    }
    for &b in chunks.remainder() {
        h = (h ^ b as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    h
}

#[inline]
fn finalize_hash(mut h: u64) -> u64 {
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^ (h >> 31)
}

#[derive(Clone, Copy)]
struct FastBuildHasher(u64);

struct FastHasher(u64);

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher(self.0)
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        finalize_hash(self.0)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.0 = mix_bytes(self.0, bytes);
    }

    /// Fast single-byte path for stdlib `str::hash`'s trailing `0xff` terminator.
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0 ^ i as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
}

#[derive(Clone)]
pub struct CachedResponse {
    pub body: Bytes,
    pub content_type: HeaderValue,
    pub instance_header: HeaderValue,
}

#[derive(Debug, Clone)]
pub struct InFlightError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: Arc<str>,
}

struct CacheSlot {
    value: CachedResponse,
    expires_at: Instant,
    byte_len: usize,
}

type InFlightResult = Result<CachedResponse, InFlightError>;
type InFlightTx = watch::Sender<Option<InFlightResult>>;
pub type InFlightRx = watch::Receiver<Option<InFlightResult>>;

struct EntriesShard {
    entries: HashMap<Arc<str>, CacheSlot, FastBuildHasher>,
    order: VecDeque<(Arc<str>, Instant)>,
    used_bytes: usize,
}

impl EntriesShard {
    fn new(seed: u64) -> Self {
        Self {
            entries: HashMap::with_hasher(FastBuildHasher(seed)),
            order: VecDeque::new(),
            used_bytes: 0,
        }
    }

    fn evict_expired(
        &mut self,
        now: Instant,
        total_entries: &AtomicUsize,
        total_bytes: &AtomicUsize,
    ) {
        while let Some((_, front_exp)) = self.order.front() {
            if *front_exp > now {
                break;
            }
            if let Some((key, exp)) = self.order.pop_front() {
                if let Some(slot) = self.entries.get(&key) {
                    if slot.expires_at == exp {
                        if let Some(removed) = self.entries.remove(&key) {
                            self.used_bytes = self.used_bytes.saturating_sub(removed.byte_len);
                            total_entries.fetch_sub(1, Ordering::Relaxed);
                            total_bytes.fetch_sub(removed.byte_len, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    fn evict_oldest(&mut self, total_entries: &AtomicUsize, total_bytes: &AtomicUsize) -> bool {
        while let Some((key, exp)) = self.order.pop_front() {
            if let Some(slot) = self.entries.get(&key) {
                if slot.expires_at == exp {
                    if let Some(removed) = self.entries.remove(&key) {
                        self.used_bytes = self.used_bytes.saturating_sub(removed.byte_len);
                        total_entries.fetch_sub(1, Ordering::Relaxed);
                        total_bytes.fetch_sub(removed.byte_len, Ordering::Relaxed);
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Compacts dead tombstones left by overwrites/expiries so `order` never grows unboundedly.
    fn compact_order_if_needed(&mut self) {
        let live = self.entries.len();
        if self.order.len() > live.saturating_mul(2).saturating_add(32) {
            self.order.retain(|(key, exp)| {
                self.entries
                    .get(key)
                    .is_some_and(|slot| slot.expires_at == *exp)
            });
            if self.order.capacity() > live.saturating_mul(4).saturating_add(64) {
                self.order
                    .shrink_to(live.saturating_mul(2).saturating_add(32));
            }
        }
    }
}

/// Cache-line padded `entries` (`RwLock`) and separately padded `in_flight` (`Mutex`) eliminate
/// false sharing between read-heavy cache HITs and singleflight coordination.
#[repr(align(64))]
struct EntriesLock(RwLock<EntriesShard>);

#[repr(align(64))]
struct FlightsLock(Mutex<HashMap<Arc<str>, Option<InFlightTx>, FastBuildHasher>>);

struct Shard {
    entries: EntriesLock,
    in_flight: FlightsLock,
}

impl Shard {
    fn new(seed: u64) -> Self {
        Self {
            entries: EntriesLock(RwLock::new(EntriesShard::new(seed))),
            in_flight: FlightsLock(Mutex::new(HashMap::with_hasher(FastBuildHasher(
                seed.wrapping_add(0x517C_C1B7_2722_0A95),
            )))),
        }
    }
}

#[repr(align(64))]
struct CacheCounters {
    total_entries: AtomicUsize,
    total_bytes: AtomicUsize,
}

pub enum CoalesceRole {
    /// Entry appeared in cache before singleflight acquisition (eliminates cache-to-flight TOCTOU).
    Hit(CachedResponse),
    /// Caller owns the upstream fetch and must call `complete_ok` / `complete_err`.
    Leader(FlightLeader),
    /// Another caller is already fetching this identical query; await its result.
    Follower(InFlightRx),
}

pub struct FlightLeader {
    cache: Arc<ResponseCache>,
    shard_idx: usize,
    key: Arc<str>,
    completed: bool,
}

impl FlightLeader {
    pub fn complete_ok(mut self, response: CachedResponse) {
        self.completed = true;
        self.cache
            .insert_in_shard(self.shard_idx, self.key.clone(), response.clone());
        let tx = {
            let mut flights = self.cache.shards[self.shard_idx]
                .in_flight
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            flights.remove(&self.key).flatten()
        };
        if let Some(tx) = tx {
            let _ = tx.send(Some(Ok(response)));
        }
    }

    pub fn complete_err(mut self, err: InFlightError) {
        self.completed = true;
        let tx = {
            let mut flights = self.cache.shards[self.shard_idx]
                .in_flight
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            flights.remove(&self.key).flatten()
        };
        if let Some(tx) = tx {
            let _ = tx.send(Some(Err(err)));
        }
    }
}

impl Drop for FlightLeader {
    fn drop(&mut self) {
        if !self.completed {
            let tx = {
                let mut flights = self.cache.shards[self.shard_idx]
                    .in_flight
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                flights.remove(&self.key).flatten()
            };
            drop(tx);
        }
    }
}

/// 64-shard, cache-line-aligned, globally memory-bounded TTL response cache with lazy singleflight
/// coalescing. Uses a global `max_bytes` budget (avoiding per-shard fragmentation so 100–512 KiB
/// SearXNG JSON pages cache cleanly even at default 4 MiB total budget).
pub struct ResponseCache {
    shards: [Shard; NUM_SHARDS],
    seed: u64,
    ttl: Duration,
    max_bytes: usize,
    counters: CacheCounters,
}

impl ResponseCache {
    pub fn new(ttl: Duration, max_bytes: usize) -> Self {
        let seed = process_seed();
        let effective_max = if ttl.is_zero() || max_bytes == 0 {
            0
        } else {
            max_bytes
        };
        Self {
            shards: std::array::from_fn(|i| {
                Shard::new(seed.wrapping_add((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)))
            }),
            seed,
            ttl,
            max_bytes: effective_max,
            counters: CacheCounters {
                total_entries: AtomicUsize::new(0),
                total_bytes: AtomicUsize::new(0),
            },
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        !self.ttl.is_zero() && self.max_bytes > 0
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.counters.total_entries.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn used_bytes(&self) -> usize {
        self.counters.total_bytes.load(Ordering::Relaxed)
    }

    #[inline]
    fn shard_index(&self, key: &str) -> usize {
        let h = finalize_hash(mix_bytes(self.seed, key.as_bytes()));
        ((h >> 58) as usize) & (NUM_SHARDS - 1)
    }

    /// Lock-parallel read lookup; never upgrades to a write lock and never touches mutable global
    /// counters on the hot path.
    pub fn get(&self, key: &str) -> Option<CachedResponse> {
        if !self.is_enabled() || key.len() > MAX_CACHE_KEY_BYTES {
            return None;
        }
        let idx = self.shard_index(key);
        let shard = self.shards[idx]
            .entries
            .0
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let slot = shard.entries.get(key)?;
        if slot.expires_at > Instant::now() {
            Some(slot.value.clone())
        } else {
            None
        }
    }

    pub fn insert(&self, key: Arc<str>, value: CachedResponse) {
        if !self.is_enabled() {
            return;
        }
        let idx = self.shard_index(&key);
        self.insert_in_shard(idx, key, value);
    }

    /// Periodic lightweight sweep removing expired entries across all shards so idle RAM and
    /// `/metrics` gauges stay accurate without blocking active shards.
    pub fn purge_expired(&self) {
        if !self.is_enabled() || self.entry_count() == 0 {
            return;
        }
        let now = Instant::now();
        for shard_lock in &self.shards {
            let needs_purge = {
                let r = shard_lock
                    .entries
                    .0
                    .read()
                    .unwrap_or_else(|e| e.into_inner());
                r.order.front().is_some_and(|(_, exp)| *exp <= now)
            };
            if needs_purge {
                let mut w = shard_lock
                    .entries
                    .0
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                w.evict_expired(
                    now,
                    &self.counters.total_entries,
                    &self.counters.total_bytes,
                );
                w.compact_order_if_needed();
            }
        }
    }

    fn insert_in_shard(&self, idx: usize, key: Arc<str>, value: CachedResponse) {
        if !self.is_enabled() {
            return;
        }
        let body_len = value.body.len();
        if body_len == 0 || body_len > MAX_SINGLE_ENTRY_BYTES || key.len() > MAX_CACHE_KEY_BYTES {
            return;
        }

        let entry_bytes = body_len
            .saturating_add(key.len())
            .saturating_add(value.content_type.len())
            .saturating_add(value.instance_header.len())
            .saturating_add(128);
        if entry_bytes > self.max_bytes {
            return;
        }

        // Fast check: evict from target shard first; if global budget is still exceeded after
        // draining the target shard, release target lock and sweep neighbor shards one at a time
        // (strictly single-lock acquisition -> zero deadlock risk).
        {
            let mut shard = self.shards[idx]
                .entries
                .0
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            shard.evict_expired(
                now,
                &self.counters.total_entries,
                &self.counters.total_bytes,
            );

            if let Some(prev) = shard.entries.remove(&key) {
                shard.used_bytes = shard.used_bytes.saturating_sub(prev.byte_len);
                self.counters.total_entries.fetch_sub(1, Ordering::Relaxed);
                self.counters
                    .total_bytes
                    .fetch_sub(prev.byte_len, Ordering::Relaxed);
            }

            while self
                .counters
                .total_bytes
                .load(Ordering::Relaxed)
                .saturating_add(entry_bytes)
                > self.max_bytes
            {
                if !shard.evict_oldest(&self.counters.total_entries, &self.counters.total_bytes) {
                    break;
                }
            }

            if self
                .counters
                .total_bytes
                .load(Ordering::Relaxed)
                .saturating_add(entry_bytes)
                <= self.max_bytes
            {
                self.finish_insert(&mut shard, key, value, entry_bytes);
                return;
            }
        }

        // Sweep neighboring shards one lock at a time until global byte budget has room.
        let now = Instant::now();
        for step in 1..NUM_SHARDS {
            if self
                .counters
                .total_bytes
                .load(Ordering::Relaxed)
                .saturating_add(entry_bytes)
                <= self.max_bytes
            {
                break;
            }
            let victim = (idx + step) & (NUM_SHARDS - 1);
            let mut vshard = self.shards[victim]
                .entries
                .0
                .write()
                .unwrap_or_else(|e| e.into_inner());
            vshard.evict_expired(
                now,
                &self.counters.total_entries,
                &self.counters.total_bytes,
            );
            while self
                .counters
                .total_bytes
                .load(Ordering::Relaxed)
                .saturating_add(entry_bytes)
                > self.max_bytes
            {
                if !vshard.evict_oldest(&self.counters.total_entries, &self.counters.total_bytes) {
                    break;
                }
            }
        }

        // Re-acquire target shard and insert if budget now permits.
        let mut shard = self.shards[idx]
            .entries
            .0
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self
            .counters
            .total_bytes
            .load(Ordering::Relaxed)
            .saturating_add(entry_bytes)
            <= self.max_bytes
        {
            if let Some(prev) = shard.entries.remove(&key) {
                shard.used_bytes = shard.used_bytes.saturating_sub(prev.byte_len);
                self.counters.total_entries.fetch_sub(1, Ordering::Relaxed);
                self.counters
                    .total_bytes
                    .fetch_sub(prev.byte_len, Ordering::Relaxed);
            }
            self.finish_insert(&mut shard, key, value, entry_bytes);
        }
    }

    fn finish_insert(
        &self,
        shard: &mut EntriesShard,
        key: Arc<str>,
        value: CachedResponse,
        entry_bytes: usize,
    ) {
        // Compute `now` strictly inside the write lock to preserve monotonic `order` timestamps.
        let now = Instant::now();
        let Some(expires_at) = now.checked_add(self.ttl) else {
            return;
        };

        shard.order.push_back((key.clone(), expires_at));
        shard.entries.insert(
            key,
            CacheSlot {
                value,
                expires_at,
                byte_len: entry_bytes,
            },
        );
        shard.used_bytes = shard.used_bytes.saturating_add(entry_bytes);
        self.counters.total_entries.fetch_add(1, Ordering::Relaxed);
        self.counters
            .total_bytes
            .fetch_add(entry_bytes, Ordering::Relaxed);
        shard.compact_order_if_needed();
    }

    /// Atomically checks for an existing in-flight query (creating a watch channel lazily only when
    /// a follower arrives) or re-checks the cache to prevent cache-to-flight TOCTOU races.
    pub fn acquire_flight(self: &Arc<Self>, key: Arc<str>) -> CoalesceRole {
        let idx = self.shard_index(&key);
        let mut flights = self.shards[idx]
            .in_flight
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if let Some(slot) = flights.get_mut(&key) {
            let rx = match slot {
                Some(tx) => tx.subscribe(),
                None => {
                    let (tx, rx) = watch::channel(None);
                    *slot = Some(tx);
                    rx
                }
            };
            return CoalesceRole::Follower(rx);
        }

        if self.is_enabled() && key.len() <= MAX_CACHE_KEY_BYTES {
            let entries = self.shards[idx]
                .entries
                .0
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = entries.entries.get(&key) {
                if slot.expires_at > Instant::now() {
                    return CoalesceRole::Hit(slot.value.clone());
                }
            }
        }

        flights.insert(key.clone(), None);
        CoalesceRole::Leader(FlightLeader {
            cache: Arc::clone(self),
            shard_idx: idx,
            key,
            completed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_response(body: &'static str) -> CachedResponse {
        CachedResponse {
            body: Bytes::from_static(body.as_bytes()),
            content_type: HeaderValue::from_static("application/json"),
            instance_header: HeaderValue::from_static("https://mock.example"),
        }
    }

    #[test]
    fn cache_hit_ttl_expiry_and_periodic_purge() {
        let cache = ResponseCache::new(Duration::from_millis(40), 1024 * 1024);
        cache.insert(
            Arc::from("q=rust&format=json"),
            sample_response(r#"{"results":[]}"#),
        );
        assert!(cache.get("q=rust&format=json").is_some());
        assert_eq!(cache.entry_count(), 1);
        assert!(cache.used_bytes() > 0);

        std::thread::sleep(Duration::from_millis(60));
        assert!(cache.get("q=rust&format=json").is_none());

        cache.purge_expired();
        assert_eq!(cache.entry_count(), 0);
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn cache_disabled_when_ttl_or_max_bytes_zero() {
        let c1 = ResponseCache::new(Duration::ZERO, 1024 * 1024);
        assert!(!c1.is_enabled());
        c1.insert(Arc::from("q=rust"), sample_response(r#"{"results":[]}"#));
        assert!(c1.get("q=rust").is_none());

        let c2 = ResponseCache::new(Duration::from_secs(60), 0);
        assert!(!c2.is_enabled());
        c2.insert(Arc::from("q=rust"), sample_response(r#"{"results":[]}"#));
        assert!(c2.get("q=rust").is_none());
    }

    #[test]
    fn global_byte_budget_allows_large_searxng_pages_and_evicts_across_shards() {
        // 4 MiB global budget must easily cache 150 KiB SearXNG JSON pages (not fragmented by /64!)
        let cache = ResponseCache::new(Duration::from_secs(60), 4 * 1024 * 1024);
        let big_page = CachedResponse {
            body: Bytes::from(vec![b'x'; 150 * 1024]),
            content_type: HeaderValue::from_static("application/json"),
            instance_header: HeaderValue::from_static("https://mock.example"),
        };
        cache.insert(Arc::from("q=big_page&format=json"), big_page);
        assert!(cache.get("q=big_page&format=json").is_some());

        // > 512 KiB single entry cap still rejected
        let too_big = CachedResponse {
            body: Bytes::from(vec![b'y'; MAX_SINGLE_ENTRY_BYTES + 1]),
            content_type: HeaderValue::from_static("application/json"),
            instance_header: HeaderValue::from_static("https://mock.example"),
        };
        cache.insert(Arc::from("q=too_big"), too_big);
        assert!(cache.get("q=too_big").is_none());

        // > 2048 byte key skipped safely
        let long_key: Arc<str> = Arc::from("q=".to_string() + &"a".repeat(MAX_CACHE_KEY_BYTES));
        cache.insert(long_key.clone(), sample_response(r#"{"results":[]}"#));
        assert!(cache.get(&long_key).is_none());

        // Small global budget (3 KiB) strictly enforced across shards
        let small = ResponseCache::new(Duration::from_secs(60), 3072);
        let chunk = CachedResponse {
            body: Bytes::from(vec![b'z'; 900]),
            content_type: HeaderValue::from_static("application/json"),
            instance_header: HeaderValue::from_static("https://mock.example"),
        };
        for i in 0..20 {
            small.insert(Arc::from(format!("q=item_{}", i)), chunk.clone());
        }
        assert!(small.used_bytes() <= 3072);
        assert!(small.entry_count() > 0 && small.entry_count() <= 3);
    }

    #[test]
    fn repeated_overwrites_compact_tombstones_and_preserve_accurate_counts() {
        let cache = ResponseCache::new(Duration::from_secs(60), 1024 * 1024);
        let key: Arc<str> = Arc::from("q=hot&format=json");
        for _ in 0..200 {
            cache.insert(key.clone(), sample_response(r#"{"results":[1,2,3]}"#));
        }
        assert_eq!(cache.entry_count(), 1);
        let idx = cache.shard_index(&key);
        let shard = cache.shards[idx].entries.0.read().unwrap();
        assert!(
            shard.order.len() <= 64,
            "tombstones leaked: {}",
            shard.order.len()
        );
    }

    #[tokio::test]
    async fn singleflight_coalesces_preserves_error_status_and_handles_leader_drop() {
        let cache = Arc::new(ResponseCache::new(Duration::from_secs(60), 1024 * 1024));

        // 1. Success coalescing + TOCTOU cache hit check
        let leader = match cache.acquire_flight(Arc::from("q=hello")) {
            CoalesceRole::Leader(l) => l,
            _ => panic!("expected leader"),
        };
        let mut follower_rx = match cache.acquire_flight(Arc::from("q=hello")) {
            CoalesceRole::Follower(rx) => rx,
            _ => panic!("expected follower"),
        };
        let handle =
            tokio::spawn(
                async move { follower_rx.wait_for(|v| v.is_some()).await.unwrap().clone() },
            );
        leader.complete_ok(sample_response(r#"{"ok":true}"#));
        let res = handle.await.unwrap().unwrap().unwrap();
        assert_eq!(res.body, Bytes::from_static(br#"{"ok":true}"#));

        assert!(matches!(
            cache.acquire_flight(Arc::from("q=hello")),
            CoalesceRole::Hit(_)
        ));

        // 2. Structured error propagation preserves exact 400 status & error code
        let leader_err = match cache.acquire_flight(Arc::from("q=bad_param")) {
            CoalesceRole::Leader(l) => l,
            _ => panic!("expected leader"),
        };
        let mut follower_err = match cache.acquire_flight(Arc::from("q=bad_param")) {
            CoalesceRole::Follower(rx) => rx,
            _ => panic!("expected follower"),
        };
        leader_err.complete_err(InFlightError {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_query",
            message: Arc::from("bad engine"),
        });
        let err_val = follower_err
            .wait_for(|v| v.is_some())
            .await
            .unwrap()
            .clone()
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(err_val.status, StatusCode::BAD_REQUEST);
        assert_eq!(err_val.code, "invalid_query");
        assert!(cache.get("q=bad_param").is_none());

        // 3. Leader drop cleans up in_flight and wakes follower with RecvError
        let leader_drop = match cache.acquire_flight(Arc::from("q=drop")) {
            CoalesceRole::Leader(l) => l,
            _ => panic!("expected leader"),
        };
        let mut follower_drop = match cache.acquire_flight(Arc::from("q=drop")) {
            CoalesceRole::Follower(rx) => rx,
            _ => panic!("expected follower"),
        };
        drop(leader_drop);
        assert!(follower_drop.wait_for(|v| v.is_some()).await.is_err());
        assert!(matches!(
            cache.acquire_flight(Arc::from("q=drop")),
            CoalesceRole::Leader(_)
        ));
    }
}
