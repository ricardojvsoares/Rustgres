pub mod auth;
mod catalog;
mod connections;
mod files;
mod imports;
mod library;
mod tabs;

use crate::{AppState, error::ApiError};
use axum::{
    Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderValue, StatusCode, header},
    middleware::{Next, from_fn, from_fn_with_state},
    response::Response,
    routing::{delete, get, post, put},
};

const BODY_LIMIT: usize = 16 * 1024 * 1024;
/// Changes that could be reviewed can be applied. That request has the digest as well.
const APPLY_BODY_LIMIT: usize = BODY_LIMIT + 1024;
/// For requests from people who have not logged in.
const LOGIN_BODY_LIMIT: usize = 16 * 1024;

/// CodeMirror adds style elements, so inline styles must be allowed.
const CONTENT_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; \
    font-src 'self'; manifest-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

pub fn router(state: AppState) -> Router {
    let private = Router::new()
        .route("/me", get(|| async { StatusCode::OK }))
        .route("/logout", post(auth::logout))
        .route("/connections", get(connections::list).post(connections::create))
        .route("/connections/test", post(connections::test))
        .route("/connections/parse-url", post(connections::parse_url))
        .route("/connections/{id}", put(connections::update).delete(connections::delete))
        .route("/connections/{id}/catalog/schemas", get(catalog::schemas))
        .route("/connections/{id}/catalog/objects", get(catalog::objects))
        .route("/connections/{id}/catalog/search", get(catalog::search))
        .route("/connections/{id}/catalog/completion", get(catalog::completion))
        .route("/connections/{id}/catalog/details", get(catalog::details))
        .route("/connections/{id}/catalog/object", get(catalog::object))
        .route("/connections/{id}/catalog/schema", get(catalog::schema))
        .route("/connections/{id}/catalog/statement", get(catalog::statement))
        .route("/connections/{id}/catalog/diagram", get(catalog::diagram))
        .route("/connections/{id}/imports/target", get(imports::target))
        .route("/connections/{id}/imports/preview", post(imports::preview))
        .route("/connections/{id}/imports", post(imports::begin))
        .route(
            "/imports/{import}/chunks/{n}",
            put(imports::part).layer(DefaultBodyLimit::max(imports::PART_LIMIT)),
        )
        .route("/imports/{import}/finish", post(imports::finish))
        .route("/imports/{import}", delete(imports::cancel))
        .route("/tabs", get(tabs::list))
        .route("/tabs/{id}", put(tabs::save).delete(tabs::delete))
        .route("/tabs/{id}/run", post(tabs::run))
        .route("/tabs/{id}/refine", post(tabs::refine))
        .route("/split", post(tabs::split))
        .route("/tabs/{id}/explain", post(tabs::explain))
        .route("/tabs/{id}/table", post(tabs::table))
        .route("/tabs/{id}/edits/preview", post(tabs::preview_edits))
        .route(
            "/tabs/{id}/edits/apply",
            post(tabs::apply_edits).layer(DefaultBodyLimit::max(APPLY_BODY_LIMIT)),
        )
        .route("/tabs/{id}/connect", post(tabs::connect))
        .route("/tabs/{id}/cancel", post(tabs::cancel))
        .route("/tabs/{id}/disconnect", post(tabs::disconnect))
        .route("/tabs/{id}/results/{result}/rows", get(tabs::rows))
        .route("/tabs/{id}/results/{result}/count", get(tabs::count))
        .route("/tabs/{id}/results/{result}/cell", get(tabs::cell))
        .route("/tabs/{id}/results/{result}/cells", post(tabs::cells))
        .route("/tabs/{id}/results/{result}/exports", post(tabs::prepare_export))
        .route("/tabs/{id}/exports/{key}/file", get(tabs::export_file).head(tabs::only_get))
        .route("/tabs/{id}/exports/{key}", get(tabs::export_end))
        .route(
            "/export",
            post(tabs::export_rows).layer(DefaultBodyLimit::max(tabs::EXPORT_BODY_LIMIT)),
        )
        .route("/ping", post(tabs::ping))
        .route("/history", get(library::history).delete(library::clear_history))
        .route("/history/{id}", put(library::pin_history).delete(library::delete_history))
        .route("/statistics", get(library::statistics))
        .route("/statistics/runs", post(library::runs))
        .route("/saved", get(library::saved).post(library::create_saved))
        .route("/saved/{id}", put(library::update_saved).delete(library::delete_saved))
        .route("/settings/{name}", get(tabs::setting).put(tabs::set_setting))
        .fallback(|| async { ApiError::new(StatusCode::NOT_FOUND, "not_found", "Not found.") })
        .layer(from_fn_with_state(state.clone(), auth::require_login));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/login", post(auth::login).layer(DefaultBodyLimit::max(LOGIN_BODY_LIMIT)))
        .nest("/api", private)
        .fallback(files::serve)
        .layer(from_fn(auth::require_same_origin))
        .layer(from_fn(headers))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state)
}

async fn headers(request: Request, next: Next) -> Response {
    let api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CONTENT_POLICY));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    if api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
