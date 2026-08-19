use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    pub listen_addr: String,
    pub listen_port: u16,
    pub instance_refresh_interval: Duration,
    pub health_check_interval: Duration,
    pub health_check_timeout: Duration,
    pub request_timeout: Duration,
    pub max_retries: usize,
    pub strategy: LoadBalancingStrategy,
}

#[derive(Debug, Clone, Copy)]
pub enum LoadBalancingStrategy {
    RoundRobin,
    LatencyBased,
    Random,
}

impl LoadBalancingStrategy {
    /// Parses a strategy name case-insensitively, falling back to `LatencyBased`
    /// for anything unrecognized.
    fn parse(raw: &str) -> Self {
        match raw.to_lowercase().as_str() {
            "roundrobin" => Self::RoundRobin,
            "random" => Self::Random,
            _ => Self::LatencyBased,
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
            request_timeout: Duration::from_secs(30),
            max_retries: 3,
            strategy: LoadBalancingStrategy::LatencyBased,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let mut config = Self::default();

        if let Ok(port) = std::env::var("BEAMXNG_PORT") {
            if let Ok(p) = port.parse() {
                config.listen_port = p;
            }
        }

        if let Ok(addr) = std::env::var("BEAMXNG_ADDR") {
            config.listen_addr = addr;
        }

        if let Ok(strategy) = std::env::var("BEAMXNG_STRATEGY") {
            config.strategy = LoadBalancingStrategy::parse(&strategy);
        }

        config
    }

    pub fn bind_address(&self) -> String {
        format!("{}:{}", self.listen_addr, self.listen_port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_sane() {
        let config = Config::default();
        assert_eq!(config.listen_addr, "127.0.0.1");
        assert_eq!(config.listen_port, 8080);
        assert_eq!(config.max_retries, 3);
        assert!(matches!(
            config.strategy,
            LoadBalancingStrategy::LatencyBased
        ));
    }

    #[test]
    fn bind_address_formats_host_and_port() {
        let config = Config {
            listen_addr: "0.0.0.0".to_string(),
            listen_port: 3000,
            ..Config::default()
        };
        assert_eq!(config.bind_address(), "0.0.0.0:3000");
    }

    #[test]
    fn strategy_parsing_is_case_insensitive() {
        assert!(matches!(
            LoadBalancingStrategy::parse("RoundRobin"),
            LoadBalancingStrategy::RoundRobin
        ));
        assert!(matches!(
            LoadBalancingStrategy::parse("random"),
            LoadBalancingStrategy::Random
        ));
        assert!(matches!(
            LoadBalancingStrategy::parse("LATENCY"),
            LoadBalancingStrategy::LatencyBased
        ));
    }

    #[test]
    fn strategy_parsing_falls_back_to_latency_based() {
        assert!(matches!(
            LoadBalancingStrategy::parse("nonsense"),
            LoadBalancingStrategy::LatencyBased
        ));
    }
}
