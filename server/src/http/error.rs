//! How errors look to a browser: a status, and `{ "error": "..." }`.

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use crate::error::Error;

/// Lets handlers use `?` on anything that ends up as an [`Error`].
pub struct ErrorResponse(Error);

pub type Result<T, E = ErrorResponse> = std::result::Result<T, E>;

impl<E: Into<Error>> From<E> for ErrorResponse {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for ErrorResponse {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::LoginRequired | Error::WrongCredentials => StatusCode::UNAUTHORIZED,
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::LimitReached { .. } => StatusCode::TOO_MANY_REQUESTS,
            Error::Internal(error) => {
                tracing::error!("{error:#}");
                let message = "Something went wrong on our side. Please try again.";
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, message);
            }
        };
        let mut response = json_error(status, &self.0.to_string());
        if let Error::LimitReached { retry_after: Some(wait), .. } = self.0 {
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(wait.as_secs() + 1));
        }
        response
    }
}

pub fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}
