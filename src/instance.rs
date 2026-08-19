use anyhow::Result;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

const SEARX_SPACE_API: &str = "https://searx.space/data/instances.json";

#[derive(Debug, Clone)]
pub struct Instance {
    pub url: String,
    pub last_check: Option<Instant>,
    pub response_time: Option<Duration>,
    pub healthy: bool,
    pub consecutive_failures: u32,
}

impl Instance {
    fn new(url: String) -> Self {
        Self {
            url,
            last_check: None,
            response_time: None,
            healthy: true,
            consecutive_failures: 0,
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearxSpaceData {
    instances: HashMap<String, SearxInstanceInfo>,
}

#[derive(Debug, Deserialize)]
struct SearxInstanceInfo {
    #[serde(default)]
    html: Option<SearxHtmlInfo>,
}

/// Presence of this key (regardless of its contents) marks an instance as
/// offering the HTML/JSON search interface we depend on.
#[derive(Debug, Deserialize)]
struct SearxHtmlInfo {}

pub struct InstanceManager {
    instances: Arc<RwLock<Vec<Instance>>>,
    client: reqwest::Client,
    current_index: Arc<RwLock<usize>>,
}

impl Default for InstanceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl InstanceManager {
    pub fn new() -> Self {
        Self {
            instances: Arc::new(RwLock::new(Vec::new())),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("Failed to create HTTP client"),
            current_index: Arc::new(RwLock::new(0)),
        }
    }

    pub async fn fetch_instances(&self) -> Result<()> {
        info!("Fetching instances from searx.space...");

        let response = self.client.get(SEARX_SPACE_API).send().await?;

        let data: SearxSpaceData = response.json().await?;

        let mut new_instances = Vec::new();
        for (url, info) in data.instances {
            if url.starts_with("http") && info.html.is_some() {
                let clean_url = url.trim_end_matches('/').to_string();
                new_instances.push(Instance::new(clean_url));
            }
        }

        info!("Discovered {} instances", new_instances.len());

        let mut instances = self.instances.write().await;
        *instances = new_instances;

        Ok(())
    }

    pub async fn get_healthy_instances(&self) -> Vec<Instance> {
        let instances = self.instances.read().await;
        instances
            .iter()
            .filter(|i| i.healthy && i.consecutive_failures < 3)
            .cloned()
            .collect()
    }

    pub async fn select_instance(
        &self,
        strategy: crate::config::LoadBalancingStrategy,
    ) -> Option<Instance> {
        let healthy = self.get_healthy_instances().await;

        if healthy.is_empty() {
            warn!("No healthy instances available");
            return None;
        }

        match strategy {
            crate::config::LoadBalancingStrategy::RoundRobin => {
                let mut index = self.current_index.write().await;
                let selected = healthy.get(*index % healthy.len()).cloned();
                *index = index.wrapping_add(1);
                selected
            }
            crate::config::LoadBalancingStrategy::LatencyBased => healthy
                .iter()
                .filter(|i| i.response_time.is_some())
                .min_by_key(|i| i.response_time)
                .or_else(|| healthy.first())
                .cloned(),
            crate::config::LoadBalancingStrategy::Random => {
                use rand::Rng;
                let idx = rand::thread_rng().gen_range(0..healthy.len());
                healthy.get(idx).cloned()
            }
        }
    }

    pub async fn mark_instance_result(
        &self,
        url: &str,
        success: bool,
        response_time: Option<Duration>,
    ) {
        let mut instances = self.instances.write().await;

        if let Some(instance) = instances.iter_mut().find(|i| i.url == url) {
            instance.last_check = Some(Instant::now());
            instance.response_time = response_time;

            if success {
                instance.consecutive_failures = 0;
                instance.healthy = true;
            } else {
                instance.consecutive_failures += 1;
                if instance.consecutive_failures >= 3 {
                    instance.healthy = false;
                    debug!("Instance {} marked unhealthy", url);
                }
            }
        }
    }

    pub async fn health_check(&self, timeout: Duration) {
        let instances: Vec<Instance> = {
            let guard = self.instances.read().await;
            guard.clone()
        };

        for instance in instances {
            let url = format!("{}/search?q=test&format=json", instance.url);
            let start = Instant::now();

            match tokio::time::timeout(timeout, self.client.get(&url).send()).await {
                Ok(Ok(response)) if response.status().is_success() => {
                    let elapsed = start.elapsed();
                    self.mark_instance_result(&instance.url, true, Some(elapsed))
                        .await;
                    debug!(
                        "Health check passed for {} ({}ms)",
                        instance.url,
                        elapsed.as_millis()
                    );
                }
                _ => {
                    self.mark_instance_result(&instance.url, false, None).await;
                    debug!("Health check failed for {}", instance.url);
                }
            }
        }
    }

    pub async fn instance_count(&self) -> (usize, usize) {
        let instances = self.instances.read().await;
        let total = instances.len();
        let healthy = instances.iter().filter(|i| i.healthy).count();
        (healthy, total)
    }
}
