//! Artifact versions members publish on purpose, kept without the threads
//! they came from (ADR 0172): for anyone with the page's link, where the org
//! allows links and takes published artifacts.

use axum::extract::{Extension, Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use silt_proto::{PublishRequest, Published};

use crate::accounts::random_token;
use crate::links::{framed, gone, private_page, shell};
use crate::pages::escape;
use crate::{ApiError, Caller, Server, bad_request, forbidden, hash, id_bytes, not_found, now_ms};

pub(crate) fn device_routes() -> Router<Server> {
    Router::new().route("/v1/published", get(list).post(publish)).route("/v1/published/{id}/unpublish", post(unpublish))
}

pub(crate) fn page_routes() -> Router<Server> {
    Router::new().route("/p/{token}", get(page)).route("/p/{token}/content", get(content))
}

async fn publish(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(request): Json<PublishRequest>,
) -> Result<Json<Published>, ApiError> {
    let db = server.db();
    if !crate::orgs::settings(db).await?.sync.takes_artifacts() {
        return Err(forbidden("this server's org doesn't take published artifacts; its admins can turn them on"));
    }
    if !["html", "image", "text", "markdown", "svg"].contains(&request.kind.as_str()) {
        return Err(bad_request(format!("an artifact of kind {} isn't published on its own", request.kind)));
    }
    if request.title.chars().count() > 200 || request.artifact.is_empty() || request.artifact.len() > 100 {
        return Err(bad_request("a published artifact has an id and a title of at most 200 characters"));
    }
    for blob in std::iter::once(&request.blob).chain(request.style.as_ref()) {
        let hash = blob.parse().map_err(|_| bad_request("invalid blob hash"))?;
        if server.shared.blobs.get(hash).await.is_err() {
            return Err(bad_request(format!("upload blob {blob} first")));
        }
    }
    let token = random_token();
    let (token_hash, thread, now) = (hash(&token), id_bytes(request.thread.0), now_ms());
    let id = sqlx::query_scalar!(
        "INSERT INTO published_artifacts
             (token_hash, owner_id, thread_id, artifact_id, version, title, kind, media_type, blob, style, created_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id AS \"id!: i64\"",
        token_hash,
        caller.user,
        thread,
        request.artifact,
        request.version,
        request.title,
        request.kind,
        request.media_type,
        request.blob,
        request.style,
        now,
    )
    .fetch_one(db)
    .await?;
    Ok(Json(Published {
        id,
        artifact: request.artifact,
        version: request.version,
        title: request.title,
        created_ms: now,
        url: Some(format!("{}/p/{token}", server.config().public_url())),
    }))
}

async fn list(State(server): State<Server>, Extension(caller): Extension<Caller>) -> Result<Json<Vec<Published>>, ApiError> {
    let rows = sqlx::query!(
        r#"SELECT id, artifact_id, version AS "version: u32", title, created_ms FROM published_artifacts
           WHERE owner_id = ? AND removed_ms IS NULL ORDER BY created_ms DESC"#,
        caller.user
    )
    .fetch_all(server.db())
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| Published {
                id: row.id,
                artifact: row.artifact_id,
                version: row.version,
                title: row.title,
                created_ms: row.created_ms,
                url: None,
            })
            .collect(),
    ))
}

async fn unpublish(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let now = now_ms();
    let done = sqlx::query!(
        "UPDATE published_artifacts SET removed_ms = ?, removed_by_sync = 0 WHERE id = ? AND owner_id = ? AND removed_ms IS NULL",
        now,
        id,
        caller.user,
    )
    .execute(server.db())
    .await?
    .rows_affected();
    if done == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A published artifact behind its page's token, while the org takes them
/// and allows links.
struct Shown {
    title: String,
    owner: String,
    version: u32,
    kind: String,
    media_type: String,
    blob: String,
    style: Option<String>,
}

async fn shown(server: &Server, token: &str) -> Result<Option<Shown>, sqlx::Error> {
    let settings = crate::orgs::settings(server.db()).await?;
    if !settings.links || !settings.sync.takes_artifacts() {
        return Ok(None);
    }
    let token_hash = hash(token);
    let row = sqlx::query!(
        r#"SELECT p.title, u.name AS owner, p.version AS "version: u32", p.kind, p.media_type, p.blob, p.style
           FROM published_artifacts p JOIN users u ON u.id = p.owner_id
           WHERE p.token_hash = ? AND p.removed_ms IS NULL"#,
        token_hash
    )
    .fetch_optional(server.db())
    .await?;
    Ok(row.map(|row| Shown {
        title: row.title,
        owner: row.owner,
        version: row.version,
        kind: row.kind,
        media_type: row.media_type,
        blob: row.blob,
        style: row.style,
    }))
}

async fn page(State(server): State<Server>, Path(token): Path<String>) -> Response {
    match shown(&server, &token).await {
        Ok(Some(shown)) => {
            let title = escape(&shown.title);
            let source = format!("{}/content", escape(&token));
            let body = match shown.kind.as_str() {
                "html" => format!(
                    r#"<iframe src="{source}" sandbox="allow-scripts" referrerpolicy="no-referrer" title="{title}" style="width:100%;height:80vh;border:1px solid #d0d7de;border-radius:6px;background:#fff"></iframe>"#
                ),
                _ => format!(
                    r#"<iframe src="{source}" sandbox="" referrerpolicy="no-referrer" title="{title}" style="width:100%;height:80vh;border:1px solid #d0d7de;border-radius:6px;background:#fff"></iframe>"#
                ),
            };
            let body = format!(
                "<h1>{title}</h1><p class=\"meta\">published by {} · version {}</p>{body}",
                escape(&shown.owner),
                shown.version
            );
            private_page(StatusCode::OK, shell(&shown.title, &body))
        }
        Ok(None) => private_page(StatusCode::NOT_FOUND, gone()),
        Err(error) => {
            tracing::warn!(%error, "could not show a published artifact");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A published version's content, sandboxed by its own headers wherever
/// it's opened, as a link's is.
async fn content(State(server): State<Server>, Path(token): Path<String>) -> Response {
    let shown = match shown(&server, &token).await {
        Ok(Some(shown)) => shown,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::warn!(%error, "could not open a published artifact");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(hash) = shown.blob.parse() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(mut bytes) = server.shared.blobs.get(hash).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let vendor =
        (shown.kind == "html" && server.config().artifact_proxy).then(|| format!("{}/vendor/", server.config().public_url()));
    if shown.kind == "html" {
        let css = match shown.style.as_deref().and_then(|style| style.parse().ok()) {
            Some(style) => server.shared.blobs.get(style).await.ok(),
            None => None,
        };
        let css = css.map(|css| String::from_utf8_lossy(&css).into_owned());
        bytes = framed(&String::from_utf8_lossy(&bytes), css.as_deref(), vendor.as_deref(), None).into_bytes();
    }
    let policy = format!("sandbox allow-scripts; {}", silt_design::frame::policy(vendor.as_deref()));
    let media_type =
        if shown.media_type.starts_with("text/") { format!("{}; charset=utf-8", shown.media_type) } else { shown.media_type };
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&media_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&policy) {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    response
}
