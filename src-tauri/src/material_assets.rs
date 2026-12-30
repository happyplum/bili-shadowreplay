//! The desktop preview resolves each request against the current material
//! directory so a directory switch does not require restarting the server.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    body::Body,
    extract::{Query, Request},
    http::{header, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use tokio::sync::RwLock;
use tower_http::services::{ServeDir, ServeFile};

use crate::{
    config::Config, database::Database, material::REFERENCE_PREFIX, preview_audio,
    safe_path::join_relative, temp_storage::TempStorage,
};

// An external path can only come from a registered key. Neither endpoint
// accepts a client-supplied path outside the material directory.
async fn reference(db: &Database, key: &str) -> Result<Option<PathBuf>, StatusCode> {
    if !key.starts_with(REFERENCE_PREFIX) {
        return Ok(None);
    }
    db.referenced_source(key)
        .await
        .map(|path| path.map(PathBuf::from))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) fn router(
    config: Arc<RwLock<Config>>,
    db: Arc<Database>,
    temp_storage: TempStorage,
) -> Router {
    let audio_config = config.clone();
    let audio_db = db.clone();
    Router::new()
        .route(
            "/preview_audio",
            get(
                move |Query(query): Query<preview_audio::ChunkQuery>| async move {
                    let source = match reference(&audio_db, &query.file).await? {
                        Some(path) => path,
                        None => {
                            let output = audio_config.read().await.output.clone();
                            join_relative(Path::new(&output), &query.file)
                                .ok_or(StatusCode::BAD_REQUEST)?
                        }
                    };
                    Ok::<_, StatusCode>(
                        preview_audio::respond(&source, temp_storage.root(), query).await,
                    )
                },
            ),
        )
        .nest_service(
            "/output",
            get(move |request: Request| async move {
                let screenshot = request.uri().path().starts_with("/screenshots/");
                let key = request.uri().path().trim_start_matches('/');
                let result = match reference(&db, key).await {
                    Ok(Some(path)) => ServeFile::new(path).try_call(request).await,
                    Ok(None) => {
                        let output = config.read().await.output.clone();
                        ServeDir::new(output).try_call(request).await
                    }
                    Err(status) => return status.into_response(),
                };
                match result {
                    Ok(response) => {
                        let mut response = response.map(Body::new);
                        if screenshot {
                            // Different roots can contain different PNGs at the same URL.
                            response.headers_mut().insert(
                                header::CACHE_CONTROL,
                                HeaderValue::from_static("no-store"),
                            );
                        }
                        response
                    }
                    Err(error) => {
                        log::warn!("Cannot serve material: {error}");
                        StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    }
                }
            }),
        )
}
