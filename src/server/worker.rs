use crate::extract::{extract, ExtractSpec};
use crate::fetch::Fetcher;
use crate::models::{Job, Selector};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tracing::{error, info};

pub async fn run(pool: PgPool, fetcher: Fetcher, concurrency: usize) {
    let semaphore = Arc::new(Semaphore::new(concurrency.max(1)));
    loop {
        if let Err(e) = process_pending(&pool, &fetcher, &semaphore).await {
            error!("worker error: {}", e);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn process_pending(
    pool: &PgPool,
    fetcher: &Fetcher,
    semaphore: &Arc<Semaphore>,
) -> anyhow::Result<()> {
    let jobs = sqlx::query_as::<_, Job>(
        "UPDATE jobs SET status = 'running' WHERE id IN (
            SELECT id FROM jobs WHERE status = 'pending'
            ORDER BY created_at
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

async fn run_job(pool: &PgPool, fetcher: &Fetcher, job: Job) {
    let selectors: Vec<Selector> =
        serde_json::from_value(job.selectors.clone()).unwrap_or_default();
    let spec = ExtractSpec {
        selectors,
        item: None,
    };

    let outcome = match fetcher.get(&job.url).await {
        Ok(html) => extract(&html, &spec, url::Url::parse(&job.url).ok().as_ref()),
        Err(e) => Err(e),
    };

    match outcome {
        Ok(data) => {
            let stored = sqlx::query("INSERT INTO scraped_results (job_id, data) VALUES ($1, $2)")
                .bind(job.id)
                .bind(&data)
                .execute(pool)
                .await;
            if let Err(e) = stored {
                mark_failed(pool, &job, &e.to_string()).await;
                return;
            }
            let _ = sqlx::query(
                "UPDATE jobs SET status = 'completed', finished_at = now() WHERE id = $1",
            )
            .bind(job.id)
            .execute(pool)
            .await;
            info!("job {} completed", job.id);
        }
        Err(e) => mark_failed(pool, &job, &e.to_string()).await,
    }
}

async fn mark_failed(pool: &PgPool, job: &Job, message: &str) {
    let _ = sqlx::query(
        "UPDATE jobs SET status = 'failed', error_msg = $1, finished_at = now() WHERE id = $2",
    )
    .bind(message)
    .bind(job.id)
    .execute(pool)
    .await;
    error!("job {} failed: {}", job.id, message);
}
