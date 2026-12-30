use crate::{
    pg::event::{FailKind, PgFail},
    store::StoreError,
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

/// An API failure, sent as `{"error":{"code","message","pg"}}`.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    /// What Postgres reported, when it caused the failure.
    pub pg: Option<Box<PgFail>>,
    /// One more field that some failures have beside `error`.
    pub beside: Option<Box<(&'static str, Value)>>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { status, code, message: message.into(), pg: None, beside: None }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        ApiError::new(StatusCode::BAD_REQUEST, "invalid", message)
    }

    pub fn not_found(what: &str) -> Self {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", format!("{what} was not found."))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
}

impl From<PgFail> for ApiError {
    fn from(fail: PgFail) -> Self {
        let code = match fail.kind {
            FailKind::Rejected => "rejected",
            FailKind::Expired => "expired",
            FailKind::Sql
            | FailKind::Cancelled
            | FailKind::Connection
            | FailKind::Refused
            | FailKind::SshKey => "postgres",
        };
        ApiError {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message: fail.message.clone(),
            pg: Some(Box::new(fail)),
            beside: None,
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::WrongKey => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "wrong_key", e.to_string())
            }
            StoreError::Other(message) => ApiError::internal(message),
        }
    }
}

impl ApiError {
    pub fn body(&self) -> Value {
        let error = json!({ "code": self.code, "message": self.message, "pg": self.pg });
        let mut body = json!({ "error": error });
        if let Some((name, value)) = self.beside.as_deref() {
            body[*name] = value.clone();
        }
        body
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body())).into_response()
    }
}
