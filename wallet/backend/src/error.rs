use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use evbanking_contracts::refusal_metadata;
use serde_json::json;
use tonic::{Code, Status};

/// The BFF's HTTP error surface. Renders as `{ "error": <message> }` with a status
/// mapped from the upstream gRPC code — matching the frontend's `httpStatusFor` /
/// `errorDetail` helpers. A move the scope's policy refused also carries `limit` (decimal
/// USDT) and `required_kyc_level`, each only when the hub named it.
pub enum ApiError {
	/// No valid session / access token (401).
	Unauthenticated,
	/// CSRF double-submit check failed (403).
	Csrf,
	/// A money route got a body that is not declared `application/json` (415).
	UnsupportedMediaType,
	/// Client input rejected before any upstream call (400).
	BadRequest(String),
	/// OAuth is not configured (no Google client id) (503).
	NotConfigured,
	/// A mutation failed upstream — surface the hub's client-safe detail.
	Grpc(Status),
	/// A read failed upstream — map the code, but surface a fixed generic message
	/// (GET reads never leak hub detail, e.g. "wallet unavailable").
	ReadFailed { code: Code, message: String },
	/// An internal failure on the BFF's side, e.g. a sealed wallet intent that does not parse (502).
	Internal(String),
	/// A refusal the BFF decides itself, with a fixed code the page keys on — the wallet
	/// intent routes' `scope_mismatch`, `intent_expired`, `proof_required` and the like.
	Refused(StatusCode, &'static str),
}

impl ApiError {
	/// Build a read failure: map the gRPC code to HTTP but use the given generic message.
	pub fn read(status: Status, message: &str) -> Self {
		ApiError::ReadFailed {
			code: status.code(),
			message: message.to_string(),
		}
	}
}

/// Codes the hub uses for client-correctable conditions, whose `message()` is safe to
/// relay verbatim to the browser. Everything else (Internal/Unknown/Unavailable/DataLoss
/// and transport errors) is replaced with a generic string so internal detail never leaks.
fn client_safe(code: Code) -> bool {
	matches!(
		code,
		Code::InvalidArgument | Code::FailedPrecondition | Code::AlreadyExists | Code::NotFound | Code::PermissionDenied | Code::ResourceExhausted
	)
}

/// gRPC status code → HTTP status (mirrors `httpStatusFor` in the old TS BFF).
fn http_status_for(code: Code) -> StatusCode {
	match code {
		Code::Unauthenticated => StatusCode::UNAUTHORIZED,
		Code::PermissionDenied => StatusCode::FORBIDDEN,
		Code::InvalidArgument => StatusCode::BAD_REQUEST,
		Code::NotFound => StatusCode::NOT_FOUND,
		Code::AlreadyExists => StatusCode::CONFLICT,
		Code::FailedPrecondition => StatusCode::PRECONDITION_FAILED,
		Code::ResourceExhausted => StatusCode::TOO_MANY_REQUESTS,
		// The hub emits Unavailable on ledger/repository failure (context.rs:86,605) — a
		// transient-retryable condition, distinct from a broken upstream protocol (502).
		Code::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
		Code::DeadlineExceeded => StatusCode::GATEWAY_TIMEOUT,
		Code::Unimplemented => StatusCode::NOT_IMPLEMENTED,
		// Unknown/Internal/DataLoss stay 502 — a genuine upstream protocol failure.
		_ => StatusCode::BAD_GATEWAY,
	}
}

impl From<Status> for ApiError {
	fn from(s: Status) -> Self {
		ApiError::Grpc(s)
	}
}

/// What the hub said beside a refusal ([`refusal_metadata`]), for the page to show. Only a
/// client-safe refusal may carry it, on the same rule as the message.
fn refusal_details(status: &Status) -> serde_json::Map<String, serde_json::Value> {
	let read = |key: &str| status.metadata().get(key).and_then(|value| value.to_str().ok());
	let mut details = serde_json::Map::new();
	if client_safe(status.code()) {
		if let Some(limit) = read(refusal_metadata::LIMIT) {
			details.insert("limit".into(), limit.into());
		}
		if let Some(level) = read(refusal_metadata::REQUIRED_KYC_LEVEL).and_then(|raw| raw.parse::<u32>().ok()) {
			details.insert("required_kyc_level".into(), level.into());
		}
	}
	details
}

impl IntoResponse for ApiError {
	fn into_response(self) -> Response {
		let mut body = match &self {
			ApiError::Grpc(status) => refusal_details(status),
			_ => serde_json::Map::new(),
		};
		let (status, message) = match self {
			ApiError::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated".to_string()),
			ApiError::Csrf => (StatusCode::FORBIDDEN, "csrf".to_string()),
			ApiError::UnsupportedMediaType => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type".to_string()),
			ApiError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
			ApiError::NotConfigured => (StatusCode::SERVICE_UNAVAILABLE, "auth not configured".to_string()),
			ApiError::Internal(m) => (StatusCode::BAD_GATEWAY, m),
			ApiError::Refused(status, code) => (status, code.to_string()),
			ApiError::ReadFailed { code, message } => (http_status_for(code), message),
			ApiError::Grpc(s) => {
				// Only codes the hub uses to express client-correctable conditions carry their
				// `message()` through to the browser; the rest (Internal/Unknown/Unavailable/
				// DataLoss/transport errors) could embed DB/path/dependency detail, so they get
				// a fixed generic string and the real detail is logged server-side. The gate is
				// on the gRPC code alone — a read and a mutation with the same code leak the same.
				let detail = if client_safe(s.code()) {
					if s.message().is_empty() { "request failed".to_string() } else { s.message().to_string() }
				} else {
					tracing::warn!(code = ?s.code(), message = %s.message(), "upstream error withheld from client");
					"request failed".to_string()
				};
				(http_status_for(s.code()), detail)
			}
		};
		body.insert("error".into(), json!(message));
		(status, Json(body)).into_response()
	}
}

#[cfg(test)]
mod tests {
	use axum::body::to_bytes;

	use super::*;

	async fn render(err: ApiError) -> (StatusCode, String) {
		let resp = err.into_response();
		let status = resp.status();
		let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
		let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
		(status, body["error"].as_str().unwrap().to_string())
	}

	#[tokio::test]
	async fn internal_status_is_replaced_with_generic_message() {
		let leak = "sqlx: connection refused at postgres://hub:hunter2@10.0.0.5/bank";
		let (status, message) = render(ApiError::Grpc(Status::internal(leak))).await;
		assert_eq!(status, StatusCode::BAD_GATEWAY);
		assert_eq!(message, "request failed");
		assert!(!message.contains("postgres"));
	}

	#[tokio::test]
	async fn client_safe_status_message_passes_through() {
		let (status, message) = render(ApiError::Grpc(Status::invalid_argument("insufficient available balance"))).await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(message, "insufficient available balance");
	}

	#[tokio::test]
	async fn a_policy_refusal_carries_the_limit_and_the_level_beside_the_code() {
		let refused = |code: Code| {
			let mut status = Status::new(code, "max_per_move");
			status.metadata_mut().insert(refusal_metadata::LIMIT, "1000".parse().unwrap());
			status.metadata_mut().insert(refusal_metadata::REQUIRED_KYC_LEVEL, 2.into());
			ApiError::Grpc(status).into_response()
		};
		let body = async |response: Response| -> serde_json::Value { serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap() };

		let answer = refused(Code::FailedPrecondition);
		assert_eq!(answer.status(), StatusCode::PRECONDITION_FAILED);
		assert_eq!(body(answer).await, json!({ "error": "max_per_move", "limit": "1000", "required_kyc_level": 2 }));
		assert_eq!(body(refused(Code::Internal)).await, json!({ "error": "request failed" }), "a withheld error withholds these too");
		let plain = ApiError::Grpc(Status::failed_precondition("user_frozen")).into_response();
		assert_eq!(body(plain).await, json!({ "error": "user_frozen" }), "nothing to name, nothing added");
	}

	#[tokio::test]
	async fn unavailable_transport_error_is_withheld() {
		let (status, message) = render(ApiError::Grpc(Status::unavailable("tcp connect error: 127.0.0.1:50051"))).await;
		assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
		assert_eq!(message, "request failed");
	}

	#[test]
	fn grpc_codes_map_to_their_http_status() {
		let cases = [
			(Code::Unauthenticated, StatusCode::UNAUTHORIZED),
			(Code::PermissionDenied, StatusCode::FORBIDDEN),
			(Code::InvalidArgument, StatusCode::BAD_REQUEST),
			(Code::NotFound, StatusCode::NOT_FOUND),
			(Code::AlreadyExists, StatusCode::CONFLICT),
			(Code::FailedPrecondition, StatusCode::PRECONDITION_FAILED),
			(Code::ResourceExhausted, StatusCode::TOO_MANY_REQUESTS),
			(Code::Unavailable, StatusCode::SERVICE_UNAVAILABLE),
			(Code::DeadlineExceeded, StatusCode::GATEWAY_TIMEOUT),
			(Code::Unimplemented, StatusCode::NOT_IMPLEMENTED),
			(Code::Unknown, StatusCode::BAD_GATEWAY),
			(Code::Internal, StatusCode::BAD_GATEWAY),
			(Code::DataLoss, StatusCode::BAD_GATEWAY),
		];
		for (code, expected) in cases {
			assert_eq!(http_status_for(code), expected, "{code:?}");
		}
	}
}
