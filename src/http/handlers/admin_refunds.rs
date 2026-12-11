//! `{admin}/przelewy24/refunds`: every refund sent to Przelewy24, with its amount, request id and
//! where it stands, and a button asking the operator about one still open.

use laravel::prelude::*;
use rusty_register::models::sales::Order;
use serde_json::{Value, json};

use crate::models::RefundRequest;
use crate::money;
use crate::refunds;

pub async fn index(session: Session) -> laravel::Result<Response> {
    let requests = RefundRequest::query()
        .order_by(RefundRequest::id.desc())
        .limit(200)
        .get()
        .await?;

    let mut rows: Vec<Value> = Vec::with_capacity(requests.len());
    for request in &requests {
        let order = Order::find(request.order_id).await?;

        rows.push(json!({
            "id": request.id,
            "order": order.map(|order| order.increment_id).unwrap_or_default(),
            "refund_id": request.refund_id,
            "amount": money::format(request.amount),
            "request_id": request.request_id,
            "status": request.status,
            "state": state_label(&request.status),
            "is_final": request.is_final(),
            "attempts": request.attempts,
            "operator_message": request.operator_message,
            "last_error": request.last_error,
            "check_url": laravel::url::route(update, request.id)?,
        }));
    }

    Ok(view(
        "przelewy24::admin.refunds",
        data! {
            rows,
            status => session.get::<String>("przelewy24.status"),
        },
    )
    .into_response())
}

/// Asks the operator about one refund, sending it first if it is still queued.
pub async fn update(session: Session, Params(id): Params<i64>) -> laravel::Result<Response> {
    let request = refunds::advance(id).await?;

    session.flash(
        "przelewy24.status",
        format!(
            "Zwrot {} ({}): {}.",
            request.request_id,
            money::format(request.amount),
            state_label(&request.status)
        ),
    );

    Ok(Redirect::to(laravel::url::route(index, ())?).into_response())
}

fn state_label(status: &str) -> &'static str {
    match status {
        RefundRequest::QUEUED => "czeka na wysłanie",
        RefundRequest::SENDING => "wysyłany",
        RefundRequest::UNKNOWN => "wynik nieznany, do sprawdzenia u operatora",
        RefundRequest::ACCEPTED => "zlecenie przyjęte przez operatora, zwrot w toku",
        RefundRequest::COMPLETED => "zwrot potwierdzony przez operatora",
        RefundRequest::REJECTED => "odrzucony przez operatora",
        RefundRequest::FAILED => "nie dotarł do operatora (błąd zlecenia)",
        _ => "nieznany stan",
    }
}
