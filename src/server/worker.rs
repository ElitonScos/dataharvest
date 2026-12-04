use crate::extract::{extract, ExtractSpec};
use crate::fetch::Fetcher;
use crate::models::{Job, Selector};
use crate::watch::diff;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tracing::{error, info};
use url::Url;

pub async fn run(pool: PgPool, fetcher: Fetcher, concurrency: usize) {
    let semaphore = Arc::new(Semaphore::new(concurrency.max(1)));
    loop {
        if let Err(e) = process_due(&pool, &fetcher, &semaphore).await {
            error!("worker error: {}", e);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn process_due(
    pool: &PgPool,
    fetcher: &Fetcher,
    semaphore: &Arc<Semaphore>,
) -> anyhow::Result<()> {
    let jobs = sqlx::query_as::<_, Job>(
        "UPDATE jobs SET status = 'running' WHERE id IN (
            SELECT id FROM jobs
            WHERE status = 'pending'
               OR (status = 'scheduled' AND next_run_at <= now())
            ORDER BY COALESCE(next_run_at, created_at)
            LIMIT 10
            FOR UPDATE SKIP LOCKED
        ) RETURNING *",
    )
    .fetch_all(pool)
    .await?;

    let mut handles = Vec::with_capacity(jobs.len());
    for job in jobs {
        let pool = pool.clone();
        let fetcher = fetcher.clone();
        let semaphore = semaphore.clone();
        handles.push(tokio::spawn(async move {
            let _permit = semaphore.acquire_owned().await;
            run_job(&pool, &fetcher, job).await;
        }));
    }
    for handle in handles {
        let _ = handle.await;
    }
    Ok(())
}

async fn scrape(fetcher: &Fetcher, job: &Job) -> anyhow::Result<Value> {
    let selectors: Vec<Selector> = serde_json::from_value(job.selectors.clone())?;
    let spec = ExtractSpec {
        selectors,
        item: job.item.clone(),
    };
    let base = Url::parse(&job.url)?;
    let html = fetcher.get_with(&job.url, job.render).await?;
    extract(&html, &spec, Some(&base))
}

async fn store_result(pool: &PgPool, job: &Job, data: &Value) -> anyhow::Result<bool> {
    let previous: Option<(Value,)> = sqlx::query_as(
        "SELECT data FROM scraped_results WHERE job_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(job.id)
    .fetch_optional(pool)
    .await?;

    let changes = previous
        .as_ref()
        .map(|(before,)| diff(before, data))
        .unwrap_or_default();
    let changed = previous.is_none() || !changes.is_empty();

    sqlx::query(
        "INSERT INTO scraped_results (job_id, data, changed, changes) VALUES ($1, $2, $3, $4)",
    )
    .bind(job.id)
    .bind(data)
    .bind(changed)
    .bind(serde_json::to_value(&changes)?)
    .execute(pool)
    .await?;
    Ok(changed)
}

async fn finish(pool: &PgPool, job: &Job, error_msg: Option<&str>) {
    let status = match (job.interval_seconds, error_msg) {
        (Some(_), _) => "scheduled",
        (None, None) => "completed",
        (None, Some(_)) => "failed",
    };
    let updated = sqlx::query(
        "UPDATE jobs SET
            status = $2,
            error_msg = $3,
            finished_at = now(),
            run_count = run_count + 1,
            next_run_at = CASE WHEN $4::int IS NULL THEN NULL
                               ELSE now() + make_interval(secs => $4::int) END
         WHERE id = $1",
    )
    .bind(job.id)
    .bind(status)
    .bind(error_msg)
    .bind(job.interval_seconds)
    .execute(pool)
    .await;
    if let Err(e) = updated {
        error!("could not update job {}: {}", job.id, e);
    }
}

async fn run_job(pool: &PgPool, fetcher: &Fetcher, job: Job) {
    let outcome = match scrape(fetcher, &job).await {
        Ok(data) => store_result(pool, &job, &data).await,
        Err(e) => Err(e),
    };
    match outcome {
        Ok(changed) => {
            finish(pool, &job, None).await;
            info!("job {} done (changed: {})", job.id, changed);
        }
        Err(e) => {
            let message = e.to_string();
            finish(pool, &job, Some(&message)).await;
            error!("job {} failed: {}", job.id, message);
        }
    }
}
