use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize)]
struct ErrorDetail {
    code: &'static str,
    message: &'static str,
}

impl ApiError {
    pub(crate) fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "admin_required",
            message: "Administrator access is required",
        }
    }

    pub(crate) fn device_owned() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "device_already_bound",
            message: "Device is already bound to another account",
        }
    }

    pub(crate) fn invalid_challenge() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_challenge",
            message: "Challenge is invalid, expired or already used",
        }
    }

    pub(crate) fn invalid_proof() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "invalid_device_proof",
            message: "Device signature verification failed",
        }
    }

    pub(crate) fn device_not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "device_not_found",
            message: "Device was not found in your account",
        }
    }
    pub(crate) fn public_message(&self) -> &'static str {
        self.message
    }
    pub(crate) fn bad_request(message: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_request",
            message,
        }
    }

    pub(crate) fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: "Invalid credentials or session",
        }
    }

    pub(crate) fn conflict() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "username_taken",
            message: "Username is already registered",
        }
    }

    pub(crate) fn busy() -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "server_busy",
            message: "Authentication capacity exceeded; retry later",
        }
    }

    pub(crate) fn internal() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: "An internal error occurred",
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(error = %error, "database operation failed");
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(ErrorBody {
                error: ErrorDetail {
                    code: self.code,
                    message: self.message,
                },
            }),
        )
            .into_response();
        response
            .headers_mut()
            .insert("cache-control", "no-store".parse().unwrap());
        response
    }
}
