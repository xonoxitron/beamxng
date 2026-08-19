use anyhow::Result;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, error, info};

use crate::{config::Config, instance::InstanceManager};

#[derive(Clone)]
pub struct AppState {
    pub manager: Arc<InstanceManager>,
    pub config: Config,
    pub client: reqwest::Client,
}

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    q: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    categories: Option<String>,
    #[serde(default)]
    engines: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    pageno: Option<u32>,
    #[serde(default)]
    time_range: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ErrorResponse {
    error: String,
    message: String,
}

pub async fn search_handler(
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
) -> Response {
    if params.q.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "invalid_query".to_string(),
                message: "Query parameter 'q' is required".to_string(),
            }),
        )
            .into_response();
    }

    info!(
        "Search request: query='{}' format={:?}",
        params.q, params.format
    );

    for attempt in 1..=state.config.max_retries {
        match perform_search(&state, &params).await {
            Ok(response) => {
                debug!("Search successful on attempt {}", attempt);
                return response;
            }
            Err(e) => {
                error!("Search attempt {} failed: {}", attempt, e);
                if attempt == state.config.max_retries {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(ErrorResponse {
                            error: "search_failed".to_string(),
                            message: format!(
                                "All {} attempts failed. No healthy instances available.",
                                state.config.max_retries
                            ),
                        }),
                    )
                        .into_response();
                }
                tokio::time::sleep(std::time::Duration::from_millis(100 * attempt as u64)).await;
            }
        }
    }

    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrorResponse {
            error: "unknown_error".to_string(),
            message: "Unexpected error occurred".to_string(),
        }),
    )
        .into_response()
}

async fn perform_search(state: &AppState, params: &SearchParams) -> Result<Response> {
    let instance = state
        .manager
        .select_instance(state.config.strategy)
        .await
        .ok_or_else(|| anyhow::anyhow!("No healthy instances available"))?;

    let mut url = format!("{}/search", instance.url);
    let mut query_params = vec![
        ("q", params.q.clone()),
        (
            "format",
            params.format.clone().unwrap_or_else(|| "json".to_string()),
        ),
    ];

    if let Some(ref cats) = params.categories {
        query_params.push(("categories", cats.clone()));
    }
    if let Some(ref eng) = params.engines {
        query_params.push(("engines", eng.clone()));
    }
    if let Some(ref lang) = params.language {
        query_params.push(("language", lang.clone()));
    }
    if let Some(page) = params.pageno {
        query_params.push(("pageno", page.to_string()));
    }
    if let Some(ref time) = params.time_range {
        query_params.push(("time_range", time.clone()));
    }

    let query_string = query_params
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    url = format!("{}?{}", url, query_string);

    debug!("Forwarding to: {}", instance.url);

    let start = Instant::now();
    let response =
        tokio::time::timeout(state.config.request_timeout, state.client.get(&url).send()).await??;

    let elapsed = start.elapsed();
    let status = response.status();
    let success = status.is_success();

    state
        .manager
        .mark_instance_result(&instance.url, success, Some(elapsed))
        .await;

    if !success {
        return Err(anyhow::anyhow!(
            "Instance returned error status: {}",
            status
        ));
    }

    let body_bytes = response.bytes().await?;

    Ok((StatusCode::OK, body_bytes.to_vec()).into_response())
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub healthy_instances: usize,
    pub total_instances: usize,
}

pub async fn health_handler(State(state): State<AppState>) -> Json<HealthResponse> {
    let (healthy, total) = state.manager.instance_count().await;

    Json(HealthResponse {
        status: if healthy > 0 {
            "healthy".to_string()
        } else {
            "unhealthy".to_string()
        },
        healthy_instances: healthy,
        total_instances: total,
    })
}

#[derive(Serialize)]
pub struct InstanceResponse {
    pub url: String,
    pub response_time_ms: Option<u64>,
}

pub async fn instances_handler(State(state): State<AppState>) -> Json<Vec<InstanceResponse>> {
    let instances = state.manager.get_healthy_instances().await;

    let response: Vec<InstanceResponse> = instances
        .iter()
        .map(|i| InstanceResponse {
            url: i.url.clone(),
            response_time_ms: i.response_time.map(|d| d.as_millis() as u64),
        })
        .collect();

    Json(response)
}
