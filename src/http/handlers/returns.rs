//! `GET /przelewy24/return/{session}`: the customer back from the payment page. Coming back
//! proves nothing about the money, so this only shows where the order stands; the status
//! notification settles it.

use laravel::prelude::*;

use crate::http::handlers::payments as pay;
use crate::money;
use crate::payments::{self, Landing};

pub async fn show(session: Session, Params(payment_session): Params<String>) -> laravel::Result<Response> {
    land(&session, &payment_session).await
}

/// The confirmation of a paid order, or the page of one still waiting or canceled.
pub async fn land(session: &Session, payment_session: &str) -> laravel::Result<Response> {
    let (payment, order) = payments::for_session(payment_session).await?.or_abort(404)?;

    let landing = payments::landing(&payment, &order);

    if landing == Landing::Paid {
        session.flash("order_id", order.id);
        return Ok(rusty_register::support::routes::redirect("shop.checkout.onepage.success")?.into_response());
    }

    let canceled = landing == Landing::Canceled;
    let simulated = matches!(landing, Landing::Pending { simulated: true });
    let retry_url = if canceled {
        None
    } else {
        Some(laravel::url::route(pay::show, payment_session)?)
    };

    Ok(view(
        "przelewy24::pending",
        data! {
            order_number => order.increment_id.clone(),
            amount => money::format(payment.amount),
            canceled,
            simulated,
            retry_url,
        },
    )
    .into_response())
}
