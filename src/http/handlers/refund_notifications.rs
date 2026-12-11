//! `POST /przelewy24/refunds/status`: the operator's final word on a refund it took.

use laravel::prelude::*;
use rusty_register::http::handlers::shop::input;
use serde_json::json;

use crate::protocol::RefundNotification;
use crate::refunds;

pub async fn store() -> laravel::Result<Response> {
    let notification = RefundNotification::from_input(&input());
    let status = refunds::notify(&notification).await?;

    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);

    Ok((status, Json(json!({ "status": status.as_u16() }))).into_response())
}
