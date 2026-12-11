//! `POST /przelewy24/status`: the operator's notification of a payment. It settles nothing until
//! the checksum, the account, the session, the currency and the amount match the stored payment
//! and `transaction/verify` confirms it. Anything but 200 makes the operator notify again.

use laravel::prelude::*;
use rusty_register::http::handlers::shop::input;
use serde_json::json;

use crate::protocol::Notification;
use crate::settlement;

pub async fn store() -> laravel::Result<Response> {
    let notification = Notification::from_input(&input());
    let outcome = settlement::receive(&notification).await?;

    let status = StatusCode::from_u16(outcome.http_status()).unwrap_or(StatusCode::BAD_REQUEST);

    Ok((status, Json(json!({ "status": outcome.as_str() }))).into_response())
}
