use crate::extract::{extract, ExtractSpec};
use crate::models::{CreateJobRequest, Job, JobResponse, ScrapedResult};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub struct ApiError(StatusCode, String);

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, message.into())
    }

    fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "job not found".into())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

fn validate(body: &CreateJobRequest) -> ApiResult<()> {
    let url = url::Url::parse(&body.url).map_err(|e| ApiError::bad_request(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ApiError::bad_request("url must be http or https"));
    }
    if body.selectors.is_empty() {
        return Err(ApiError::bad_request("at least one selector is required"));
    }
    if matches!(body.interval_seconds, Some(secs) if secs < 60) {
        return Err(ApiError::bad_request(
            "interval_seconds must be at least 60",
        ));
    }
    let spec = ExtractSpec {
        selectors: body.selectors.clone(),
        item: body.item.clone(),
    };
    extract("", &spec, None).map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(())
}

async fn find_job(pool: &PgPool, id: Uuid) -> ApiResult<Job> {
    sqlx::query_as::<_, Job>("SELECT * FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(ApiError::not_found)
}

pub async fn create_job(
    State(pool): State<PgPool>,
    Json(body): Json<CreateJobRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    validate(&body)?;
    let selectors =
        serde_json::to_value(&body.selectors).map_err(|e| ApiError::bad_request(e.to_string()))?;

    let job = sqlx::query_as::<_, Job>(
        "INSERT INTO jobs (url, selectors, item, interval_seconds, render)
         VALUES ($1, $2, $3, $4, $5) RETURNING *",
    )
    .bind(&body.url)
    .bind(&selectors)
    .bind(&body.item)
    .bind(body.interval_seconds)
    .bind(body.render)
    .fetch_one(&pool)
    .await?;

    Ok((StatusCode::CREATED, Json(json!(JobResponse::from(job)))))
}

pub async fn list_jobs(State(pool): State<PgPool>) -> ApiResult<Json<Value>> {
    let jobs = sqlx::query_as::<_, Job>("SELECT * FROM jobs ORDER BY created_at DESC LIMIT 100")
        .fetch_all(&pool)
        .await?;
    let responses: Vec<JobResponse> = jobs.into_iter().map(JobResponse::from).collect();
    Ok(Json(json!({"data": responses, "total": responses.len()})))
}

pub async fn get_job(State(pool): State<PgPool>, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let job = find_job(&pool, id).await?;
    let results = sqlx::query_as::<_, ScrapedResult>(
        "SELECT * FROM scraped_results WHERE job_id = $1 ORDER BY created_at DESC LIMIT 100",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;

    Ok(Json(json!({
        "job": JobResponse::from(job),
        "results": results.iter().map(|r| &r.data).collect::<Vec<_>>(),
    })))
}

pub async fn get_changes(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    find_job(&pool, id).await?;
    let results = sqlx::query_as::<_, ScrapedResult>(
        "SELECT * FROM scraped_results WHERE job_id = $1 AND changed
         ORDER BY created_at DESC LIMIT 100",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;

    let changes: Vec<Value> = results
        .into_iter()
        .map(|r| json!({"at": r.created_at, "changes": r.changes, "data": r.data}))
        .collect();
    Ok(Json(json!({"data": changes, "total": changes.len()})))
}

pub async fn delete_job(State(pool): State<PgPool>, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let deleted = sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
