//! `GET /przelewy24/redirect`: where checkout sends a cart paid with Przelewy24. It places the
//! cart's one order and sends the customer on to its payment; opened again, by a refresh or a
//! second tab, it finds that order instead of placing another.

use laravel::prelude::*;
use rusty_register::checkout::cart::buy_now_token;
use rusty_register::http::cart::cart;
use rusty_register::http::handlers::gateways::{redirect_to_sign_in, requires_sign_in_to_checkout};
use rusty_register::models::checkout::Cart as CartModel;
use rusty_register::support::routes::{self, Param};

use crate::checkout::{self, Placement};
use crate::http::handlers::payments;
use crate::method;

/// The session key holding the payment session this browser placed last, so a customer whose
/// cart is already gone comes back to that payment rather than an empty cart.
pub const PENDING_KEY: &str = "przelewy24.pending";

pub async fn show(session: Session) -> laravel::Result<Response> {
    let facade = cart().await;
    let model = facade
        .get_cart()
        .await?
        .filter(|cart| cart.items_count.unwrap_or(0) > 0);

    let Some(model) = model else {
        return Ok(match session.get::<String>(PENDING_KEY) {
            Some(pending) => to_payment(&session, &pending)?,
            None => routes::redirect("shop.checkout.cart.index")?.into_response(),
        });
    };

    if let Some(payment) = checkout::existing(model.id).await? {
        return to_payment(&session, payment.session());
    }

    let selected = model.payment().first().await?.map(|payment| payment.method);
    if selected.as_deref() != Some(method::CODE) || !method::is_available() {
        return Ok(Redirect::to(checkout_url(&model)?).into_response());
    }

    if requires_sign_in_to_checkout(&session).await? {
        return redirect_to_sign_in();
    }

    match checkout::place(model.id).await? {
        Placement::Placed(payment) | Placement::Existing(payment) => to_payment(&session, payment.session()),
        Placement::Gone => Ok(routes::redirect("shop.checkout.cart.index")?.into_response()),
        Placement::CouponUsedUp(message) => {
            facade.remove_coupon_code().await?;
            facade.collect_totals().await?;

            back_to_checkout(&session, &model, message)
        }
        Placement::Refused(message) => back_to_checkout(&session, &model, message),
    }
}

fn to_payment(session: &Session, payment_session: &str) -> laravel::Result<Response> {
    session.put(PENDING_KEY, payment_session);

    Ok(Redirect::to(laravel::url::route(payments::show, payment_session)?).into_response())
}

/// The checkout page of the cart, with the buy now token for a buy now cart.
fn checkout_url(model: &CartModel) -> laravel::Result<String> {
    let mut params = Vec::new();
    if model.is_buy_now == Some(true) {
        params.push(Param::Named("buy_now".to_owned(), buy_now_token(model.id)?));
    }

    routes::url("shop.checkout.onepage.index", params)
}

fn back_to_checkout(session: &Session, model: &CartModel, message: String) -> laravel::Result<Response> {
    session.flash("error", message);

    Ok(Redirect::to(checkout_url(model)?).into_response())
}
