mod routes;
mod worker;

use crate::config::Config;
use crate::fetch::{FetchOptions, Fetcher};
use axum::{
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use tracing::info;

pub async fn run(config: Config, fetch_options: FetchOptions) -> anyhow::Result<()> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&config.database_url)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;

    let fetcher = Fetcher::new(fetch_options)?;
    tokio::spawn(worker::run(
        pool.clone(),
        fetcher,
        config.worker_concurrency,
    ));

    let app = Router::new()
        .route("/health", get(health))
        .route(
            "/api/v1/jobs",
            post(routes::create_job).get(routes::list_jobs),
        )
        .route(
            "/api/v1/jobs/:id",
            get(routes::get_job).delete(routes::delete_job),
        )
        .route("/api/v1/jobs/:id/changes", get(routes::get_changes))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(pool);

    let addr = format!("0.0.0.0:{}", config.port);
    info!("DataHarvest listening on {}", addr);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "healthy"}))
}
