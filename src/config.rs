use std::time::Duration;
use tracing::warn;

pub const DEFAULT_SEARX_SPACE_URL: &str = "https://searx.space/data/instances.json";
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; BeamXNG/",
    env!("CARGO_PKG_VERSION"),
    "; +https://github.com/xonoxitron/beamxng)"
);
pub const DEFAULT_CORS_ORIGIN: &str = "*";

const MAX_TIMEOUT_SECS: u64 = 3_600; // 1 hour ceiling prevents Instant + Duration overflow panics
const MAX_INTERVAL_SECS: u64 = 7 * 86_400; // 7 days ceiling
const MAX_HEDGE_DELAY_MS: u64 = 60_000; // 60s ceiling

#[derive(Debug, Clone)]
pub struct Config {
    pub listen_addr: String,
    pub listen_port: u16,
    pub instance_refresh_interval: Duration,
    pub health_check_interval: Duration,
    pub health_check_timeout: Duration,
    pub health_check_concurrency: usize,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub attempt_timeout: Duration,
    pub max_retries: usize,
    pub strategy: LoadBalancingStrategy,
    pub cache_ttl: Duration,
    pub cache_max_bytes: usize,
    pub hedge_delay: Option<Duration>,
    pub custom_instances: Vec<String>,
    pub discover_public: bool,
    pub searx_space_url: String,
    pub user_agent: String,
    pub cors_origin: Option<String>,
    pub worker_threads: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadBalancingStrategy {
    RoundRobin,
    LatencyBased,
    Random,
}

impl LoadBalancingStrategy {
    /// Parses a strategy name case-insensitively, falling back to `LatencyBased`
    /// for anything unrecognized.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "roundrobin" | "round_robin" | "round-robin" | "rr" => Self::RoundRobin,
            "random" | "rand" => Self::Random,
            "latency" | "latencybased" | "latency_based" | "latency-based" | "ewma" | "p2c" => {
                Self::LatencyBased
            }
            other => {
                warn!(
                    strategy = other,
                    "Unknown BEAMXNG_STRATEGY, falling back to latency-based"
                );
                Self::LatencyBased
            }
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1".to_string(),
            listen_port: 8080,
            instance_refresh_interval: Duration::from_secs(300),
            health_check_interval: Duration::from_secs(60),
            health_check_timeout: Duration::from_secs(5),
            health_check_concurrency: 16,
            connect_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(30),
            attempt_timeout: Duration::from_secs(10),
            max_retries: 3,
            strategy: LoadBalancingStrategy::LatencyBased,
            cache_ttl: Duration::from_secs(60),
            cache_max_bytes: 4 * 1024 * 1024, // 4 MiB
            hedge_delay: None,
            custom_instances: Vec::new(),
            discover_public: true,
            searx_space_url: DEFAULT_SEARX_SPACE_URL.to_string(),
            user_agent: DEFAULT_USER_AGENT.to_string(),
            cors_origin: Some(DEFAULT_CORS_ORIGIN.to_string()),
            worker_threads: None,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut config = Self::default();

        if let Some(port) = lookup("BEAMXNG_PORT") {
            match port.trim().parse::<u16>() {
                Ok(p) => config.listen_port = p,
                Err(_) => warn!(value = %port, "Invalid BEAMXNG_PORT, using default"),
            }
        }

        if let Some(addr) = lookup("BEAMXNG_ADDR") {
            let trimmed = addr.trim();
            if !trimmed.is_empty() {
                config.listen_addr = trimmed.to_string();
            }
        }

        if let Some(strategy) = lookup("BEAMXNG_STRATEGY") {
            config.strategy = LoadBalancingStrategy::parse(&strategy);
        }

        if let Some(secs) = parse_u64_env(
            &lookup,
            "BEAMXNG_REFRESH_INTERVAL_SECS",
            10,
            MAX_INTERVAL_SECS,
        ) {
            config.instance_refresh_interval = Duration::from_secs(secs);
        }

        if let Some(secs) = parse_u64_env(
            &lookup,
            "BEAMXNG_HEALTH_CHECK_INTERVAL_SECS",
            5,
            MAX_INTERVAL_SECS,
        ) {
            config.health_check_interval = Duration::from_secs(secs);
        }

        if let Some(secs) = parse_u64_env(
            &lookup,
            "BEAMXNG_HEALTH_CHECK_TIMEOUT_SECS",
            1,
            MAX_TIMEOUT_SECS,
        ) {
            config.health_check_timeout = Duration::from_secs(secs);
        }

        if let Some(conc) = parse_usize_env(&lookup, "BEAMXNG_HEALTH_CHECK_CONCURRENCY", 1, 128) {
            config.health_check_concurrency = conc;
        }

        if let Some(secs) =
            parse_u64_env(&lookup, "BEAMXNG_CONNECT_TIMEOUT_SECS", 1, MAX_TIMEOUT_SECS)
        {
            config.connect_timeout = Duration::from_secs(secs);
        }

        if let Some(secs) =
            parse_u64_env(&lookup, "BEAMXNG_REQUEST_TIMEOUT_SECS", 1, MAX_TIMEOUT_SECS)
        {
            config.request_timeout = Duration::from_secs(secs);
            if config.attempt_timeout > config.request_timeout {
                config.attempt_timeout = config.request_timeout;
            }
        }

        if let Some(secs) =
            parse_u64_env(&lookup, "BEAMXNG_ATTEMPT_TIMEOUT_SECS", 1, MAX_TIMEOUT_SECS)
        {
            config.attempt_timeout = Duration::from_secs(secs).min(config.request_timeout);
        }

        if let Some(retries) = parse_usize_env(&lookup, "BEAMXNG_MAX_RETRIES", 1, 16) {
            config.max_retries = retries;
        }

        if let Some(ttl) = parse_u64_env(&lookup, "BEAMXNG_CACHE_TTL_SECS", 0, MAX_INTERVAL_SECS) {
            config.cache_ttl = Duration::from_secs(ttl);
        }

        if let Some(bytes) = parse_usize_env(
            &lookup,
            "BEAMXNG_CACHE_MAX_BYTES",
            0,
            1024 * 1024 * 1024, // 1 GiB cap
        ) {
            config.cache_max_bytes = bytes;
        }

        if let Some(ms) = parse_u64_env(&lookup, "BEAMXNG_HEDGE_DELAY_MS", 0, MAX_HEDGE_DELAY_MS) {
            config.hedge_delay = if ms == 0 {
                None
            } else {
                Some(Duration::from_millis(ms))
            };
        }

        if let Some(raw_instances) = lookup("BEAMXNG_INSTANCES") {
            config.custom_instances = raw_instances
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_string())
                .collect();
            if !config.custom_instances.is_empty() {
                config.discover_public = false;
            }
        }

        if let Some(raw) = lookup("BEAMXNG_DISCOVER_PUBLIC") {
            match raw.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => config.discover_public = true,
                "0" | "false" | "no" | "off" => config.discover_public = false,
                _ => warn!(value = %raw, "Invalid BEAMXNG_DISCOVER_PUBLIC, using default"),
            }
        }

        if let Some(url) = lookup("BEAMXNG_SEARX_SPACE_URL") {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                config.searx_space_url = trimmed.to_string();
            }
        }

        if let Some(ua) = lookup("BEAMXNG_USER_AGENT") {
            let trimmed = ua.trim();
            if !trimmed.is_empty() {
                config.user_agent = trimmed.to_string();
            }
        }

        if let Some(origin) = lookup("BEAMXNG_CORS_ORIGIN") {
            let trimmed = origin.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("off")
            {
                config.cors_origin = None;
            } else {
                config.cors_origin = Some(trimmed.to_string());
            }
        }

        if let Some(threads) = parse_usize_env(&lookup, "BEAMXNG_WORKER_THREADS", 1, 256) {
            config.worker_threads = Some(threads);
        }

        config
    }

    pub fn bind_address(&self) -> String {
        if self.listen_addr.contains(':') && !self.listen_addr.starts_with('[') {
            format!("[{}]:{}", self.listen_addr, self.listen_port)
        } else {
            format!("{}:{}", self.listen_addr, self.listen_port)
        }
    }
}

fn parse_u64_env<F>(lookup: &F, key: &str, min: u64, max: u64) -> Option<u64>
where
    F: Fn(&str) -> Option<String>,
{
    let raw = lookup(key)?;
    match raw.trim().parse::<u64>() {
        Ok(val) if val >= min => {
            if val > max {
                warn!(
                    env = key,
                    value = val,
                    max,
                    "Env var exceeds maximum; clamping"
                );
                Some(max)
            } else {
                Some(val)
            }
        }
        _ => {
            warn!(env = key, value = %raw, min, "Invalid numeric env var, using default");
            None
        }
    }
}

fn parse_usize_env<F>(lookup: &F, key: &str, min: usize, max: usize) -> Option<usize>
where
    F: Fn(&str) -> Option<String>,
{
    let raw = lookup(key)?;
    match raw.trim().parse::<usize>() {
        Ok(val) if val >= min => {
            if val > max {
                warn!(
                    env = key,
                    value = val,
                    max,
                    "Env var exceeds maximum; clamping"
                );
                Some(max)
            } else {
                Some(val)
            }
        }
        _ => {
            warn!(env = key, value = %raw, min, "Invalid numeric env var, using default");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn default_config_is_sane() {
        let config = Config::default();
        assert_eq!(config.listen_addr, "127.0.0.1");
        assert_eq!(config.listen_port, 8080);
        assert_eq!(config.instance_refresh_interval, Duration::from_secs(300));
        assert_eq!(config.health_check_interval, Duration::from_secs(60));
        assert_eq!(config.health_check_timeout, Duration::from_secs(5));
        assert_eq!(config.health_check_concurrency, 16);
        assert_eq!(config.connect_timeout, Duration::from_secs(3));
        assert_eq!(config.request_timeout, Duration::from_secs(30));
        assert_eq!(config.attempt_timeout, Duration::from_secs(10));
        assert_eq!(config.max_retries, 3);
        assert_eq!(config.strategy, LoadBalancingStrategy::LatencyBased);
        assert_eq!(config.cache_ttl, Duration::from_secs(60));
        assert_eq!(config.cache_max_bytes, 4 * 1024 * 1024);
        assert!(config.hedge_delay.is_none());
        assert!(config.custom_instances.is_empty());
        assert!(config.discover_public);
        assert_eq!(config.searx_space_url, DEFAULT_SEARX_SPACE_URL);
        assert!(config.user_agent.contains(env!("CARGO_PKG_VERSION")));
        assert_eq!(config.cors_origin.as_deref(), Some("*"));
        assert!(config.worker_threads.is_none());
    }

    #[test]
    fn bind_address_formats_ipv4_and_ipv6() {
        let ipv4 = Config {
            listen_addr: "0.0.0.0".to_string(),
            listen_port: 3000,
            ..Config::default()
        };
        assert_eq!(ipv4.bind_address(), "0.0.0.0:3000");

        let ipv6 = Config {
            listen_addr: "::1".to_string(),
            listen_port: 8080,
            ..Config::default()
        };
        assert_eq!(ipv6.bind_address(), "[::1]:8080");

        let ipv6_bracketed = Config {
            listen_addr: "[::]".to_string(),
            listen_port: 9090,
            ..Config::default()
        };
        assert_eq!(ipv6_bracketed.bind_address(), "[::]:9090");
    }

    #[test]
    fn strategy_parsing_supports_all_aliases_case_insensitively() {
        for raw in ["RoundRobin", "round_robin", "round-robin", " rr "] {
            assert_eq!(
                LoadBalancingStrategy::parse(raw),
                LoadBalancingStrategy::RoundRobin
            );
        }
        for raw in ["random", "RAND", " rand "] {
            assert_eq!(
                LoadBalancingStrategy::parse(raw),
                LoadBalancingStrategy::Random
            );
        }
        for raw in [
            "LATENCY",
            "latencybased",
            "latency_based",
            "latency-based",
            "ewma",
            "p2c",
            "",
            "nonsense",
        ] {
            assert_eq!(
                LoadBalancingStrategy::parse(raw),
                LoadBalancingStrategy::LatencyBased
            );
        }
    }

    #[test]
    fn from_lookup_parses_all_env_vars_and_disables_public_when_custom_set() {
        let vars: HashMap<&str, &str> = HashMap::from([
            ("BEAMXNG_ADDR", "0.0.0.0"),
            ("BEAMXNG_PORT", "9000"),
            ("BEAMXNG_STRATEGY", "roundrobin"),
            ("BEAMXNG_REFRESH_INTERVAL_SECS", "120"),
            ("BEAMXNG_HEALTH_CHECK_INTERVAL_SECS", "30"),
            ("BEAMXNG_HEALTH_CHECK_TIMEOUT_SECS", "3"),
            ("BEAMXNG_HEALTH_CHECK_CONCURRENCY", "32"),
            ("BEAMXNG_CONNECT_TIMEOUT_SECS", "2"),
            ("BEAMXNG_REQUEST_TIMEOUT_SECS", "20"),
            ("BEAMXNG_ATTEMPT_TIMEOUT_SECS", "7"),
            ("BEAMXNG_MAX_RETRIES", "5"),
            ("BEAMXNG_CACHE_TTL_SECS", "90"),
            ("BEAMXNG_CACHE_MAX_BYTES", "1048576"),
            ("BEAMXNG_HEDGE_DELAY_MS", "500"),
            (
                "BEAMXNG_INSTANCES",
                "http://localhost:8888/, https://searx.example.com",
            ),
            (
                "BEAMXNG_SEARX_SPACE_URL",
                "https://custom.directory/instances.json",
            ),
            ("BEAMXNG_USER_AGENT", "CustomAgent/2.0"),
            ("BEAMXNG_CORS_ORIGIN", "http://localhost:3000"),
            ("BEAMXNG_WORKER_THREADS", "4"),
        ]);

        let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
        assert_eq!(cfg.listen_addr, "0.0.0.0");
        assert_eq!(cfg.listen_port, 9000);
        assert_eq!(cfg.strategy, LoadBalancingStrategy::RoundRobin);
        assert_eq!(cfg.instance_refresh_interval, Duration::from_secs(120));
        assert_eq!(cfg.health_check_interval, Duration::from_secs(30));
        assert_eq!(cfg.health_check_timeout, Duration::from_secs(3));
        assert_eq!(cfg.health_check_concurrency, 32);
        assert_eq!(cfg.connect_timeout, Duration::from_secs(2));
        assert_eq!(cfg.request_timeout, Duration::from_secs(20));
        assert_eq!(cfg.attempt_timeout, Duration::from_secs(7));
        assert_eq!(cfg.max_retries, 5);
        assert_eq!(cfg.cache_ttl, Duration::from_secs(90));
        assert_eq!(cfg.cache_max_bytes, 1_048_576);
        assert_eq!(cfg.hedge_delay, Some(Duration::from_millis(500)));
        assert_eq!(
            cfg.custom_instances,
            vec!["http://localhost:8888", "https://searx.example.com"]
        );
        assert!(!cfg.discover_public);
        assert_eq!(
            cfg.searx_space_url,
            "https://custom.directory/instances.json"
        );
        assert_eq!(cfg.user_agent, "CustomAgent/2.0");
        assert_eq!(cfg.cors_origin.as_deref(), Some("http://localhost:3000"));
        assert_eq!(cfg.worker_threads, Some(4));
    }

    #[test]
    fn hybrid_discovery_disable_flags_and_clamping_work_safely() {
        let vars: HashMap<&str, &str> = HashMap::from([
            ("BEAMXNG_INSTANCES", "http://127.0.0.1:8888"),
            ("BEAMXNG_DISCOVER_PUBLIC", "YES"),
            ("BEAMXNG_CACHE_TTL_SECS", "0"),
            ("BEAMXNG_CACHE_MAX_BYTES", "0"),
            ("BEAMXNG_HEDGE_DELAY_MS", "0"),
            ("BEAMXNG_CORS_ORIGIN", "none"),
            ("BEAMXNG_REQUEST_TIMEOUT_SECS", "5"),
            ("BEAMXNG_HEALTH_CHECK_CONCURRENCY", "999"),
            ("BEAMXNG_MAX_RETRIES", "999"),
            // Extreme u64::MAX must clamp cleanly without overflow panic
            ("BEAMXNG_REFRESH_INTERVAL_SECS", "18446744073709551615"),
        ]);
        let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
        assert!(cfg.discover_public);
        assert_eq!(cfg.cache_ttl, Duration::ZERO);
        assert_eq!(cfg.cache_max_bytes, 0);
        assert!(cfg.hedge_delay.is_none());
        assert!(cfg.cors_origin.is_none());
        assert_eq!(cfg.request_timeout, Duration::from_secs(5));
        assert_eq!(cfg.attempt_timeout, Duration::from_secs(5));
        assert_eq!(cfg.health_check_concurrency, 128);
        assert_eq!(cfg.max_retries, 16);
        assert_eq!(
            cfg.instance_refresh_interval,
            Duration::from_secs(MAX_INTERVAL_SECS)
        );
    }

    #[test]
    fn invalid_and_blank_values_fall_back_to_defaults() {
        let vars: HashMap<&str, &str> = HashMap::from([
            ("BEAMXNG_ADDR", "   "),
            ("BEAMXNG_PORT", "not_a_port"),
            ("BEAMXNG_MAX_RETRIES", "0"),
            ("BEAMXNG_REQUEST_TIMEOUT_SECS", "0"),
            ("BEAMXNG_ATTEMPT_TIMEOUT_SECS", "0"),
            ("BEAMXNG_CONNECT_TIMEOUT_SECS", "0"),
            ("BEAMXNG_REFRESH_INTERVAL_SECS", "9"),
            ("BEAMXNG_HEALTH_CHECK_INTERVAL_SECS", "4"),
            ("BEAMXNG_HEALTH_CHECK_TIMEOUT_SECS", "0"),
            ("BEAMXNG_HEALTH_CHECK_CONCURRENCY", "0"),
            ("BEAMXNG_INSTANCES", " , , "),
            ("BEAMXNG_DISCOVER_PUBLIC", "maybe"),
            ("BEAMXNG_SEARX_SPACE_URL", "  "),
            ("BEAMXNG_USER_AGENT", "  "),
        ]);
        let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
        assert_eq!(cfg.listen_addr, "127.0.0.1");
        assert_eq!(cfg.listen_port, 8080);
        assert_eq!(cfg.max_retries, 3);
        assert_eq!(cfg.request_timeout, Duration::from_secs(30));
        assert_eq!(cfg.attempt_timeout, Duration::from_secs(10));
        assert_eq!(cfg.connect_timeout, Duration::from_secs(3));
        assert_eq!(cfg.instance_refresh_interval, Duration::from_secs(300));
        assert_eq!(cfg.health_check_interval, Duration::from_secs(60));
        assert_eq!(cfg.health_check_timeout, Duration::from_secs(5));
        assert_eq!(cfg.health_check_concurrency, 16);
        assert!(cfg.custom_instances.is_empty());
        assert!(cfg.discover_public);
        assert_eq!(cfg.searx_space_url, DEFAULT_SEARX_SPACE_URL);
        assert_eq!(cfg.user_agent, DEFAULT_USER_AGENT);
    }

    #[test]
    fn worker_threads_falsy_discovery_cors_and_upper_clamps() {
        for falsy in ["0", "false", "NO", "off"] {
            let vars = HashMap::from([("BEAMXNG_DISCOVER_PUBLIC", falsy)]);
            let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
            assert!(
                !cfg.discover_public,
                "expected {} to disable discovery",
                falsy
            );
        }

        for off in ["", "   ", "off", "NONE"] {
            let vars = HashMap::from([("BEAMXNG_CORS_ORIGIN", off)]);
            let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
            assert!(cfg.cors_origin.is_none());
        }

        let vars = HashMap::from([
            ("BEAMXNG_WORKER_THREADS", "999"),
            ("BEAMXNG_REQUEST_TIMEOUT_SECS", "10"),
            ("BEAMXNG_ATTEMPT_TIMEOUT_SECS", "99"),
            ("BEAMXNG_HEDGE_DELAY_MS", "999999"),
            ("BEAMXNG_CACHE_MAX_BYTES", "999999999999"),
        ]);
        let cfg = Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_string()));
        assert_eq!(cfg.worker_threads, Some(256));
        assert_eq!(cfg.attempt_timeout, Duration::from_secs(10));
        assert_eq!(
            cfg.hedge_delay,
            Some(Duration::from_millis(MAX_HEDGE_DELAY_MS))
        );
        assert_eq!(cfg.cache_max_bytes, 1024 * 1024 * 1024);

        let bad_wt = HashMap::from([("BEAMXNG_WORKER_THREADS", "0")]);
        assert!(
            Config::from_lookup(|k| bad_wt.get(k).map(|v| (*v).to_string()))
                .worker_threads
                .is_none()
        );
    }
}
