//! `GET /przelewy24/pay/{session}`: the payment page of a placed order, registered with the
//! operator at most once. When there is nothing to pay, or the operator could not be reached,
//! the customer lands on the order's page with a way to try again.

use laravel::prelude::*;

use crate::http::handlers::returns;
use crate::payments::{self, Next};

pub async fn show(session: Session, Params(payment_session): Params<String>) -> laravel::Result<Response> {
    payments::for_session(&payment_session).await?.or_abort(404)?;

    match payments::open(&payment_session).await {
        Ok(Next::PaymentPage(url)) => Ok(Redirect::to(url).into_response()),
        Ok(Next::Landing) => returns::land(&session, &payment_session).await,
        Err(error) => {
            tracing::error!(session = %payment_session, error = %error, "przelewy24: opening the payment failed");
            returns::land(&session, &payment_session).await
        }
    }
}
