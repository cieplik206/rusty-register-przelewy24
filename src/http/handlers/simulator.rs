//! The local simulator: a signed page standing in for the payment page while `P24_MODE` is
//! `simulator` outside production, to practise the way back from the payment. Its "paid" button
//! settles nothing: no invoice, no transaction, the order stays waiting for its payment.

use laravel::prelude::*;

use crate::config;
use crate::http::handlers::returns;
use crate::money;
use crate::payments;

#[laravel::input]
pub struct Choice {
    pub result: String,
}

pub async fn show(Params(payment_session): Params<String>) -> laravel::Result<Response> {
    laravel::abort_unless(simulator_allowed(), 404)?;
    let (payment, order) = payments::for_session(&payment_session).await?.or_abort(404)?;

    Ok(view(
        "przelewy24::simulator",
        data! {
            order_number => order.increment_id.clone(),
            amount => money::format(payment.amount),
            action => laravel::url::signed_route(show, payment_session.as_str())?,
        },
    )
    .into_response())
}

pub async fn store(Params(payment_session): Params<String>, request: Request) -> laravel::Result<Response> {
    laravel::abort_unless(simulator_allowed(), 404)?;
    payments::for_session(&payment_session).await?.or_abort(404)?;

    let choice: Choice = request.parse()?;
    if choice.result == "paid" {
        payments::simulate(&payment_session).await?;
        tracing::info!(session = %payment_session, "przelewy24: simulated payment, nothing settled");
    }

    Ok(Redirect::to(laravel::url::route(returns::show, payment_session.as_str())?).into_response())
}

fn simulator_allowed() -> bool {
    let config = config::current();

    config.is_simulator() && !laravel::config().app.env.is_production()
}
