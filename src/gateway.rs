//! `przelewy24` in the storefront's payment gateway registry (`rusty_register::payment::gateways`).
//! Registered whenever the provider is; checkout lists it only while the store's configuration
//! switches it on and its credentials are complete.

use std::sync::Arc;

use laravel::container::Registrar;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};

use crate::http::handlers::payments;
use crate::protocol::CURRENCY;
use crate::{checkout, config, method};

pub fn register(app: &Registrar) {
    gateways::register(app, Arc::new(Przelewy24Gateway));
}

struct Przelewy24Gateway;

impl Gateway for Przelewy24Gateway {
    fn code(&self) -> &str {
        method::CODE
    }

    fn is_available<'a>(&'a self, cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async move {
            if !method::is_available() {
                return Ok(false);
            }

            let Some(model) = cart.get_cart().await? else {
                return Ok(false);
            };

            Ok([&model.base_currency_code, &model.cart_currency_code]
                .iter()
                .all(|code| code.as_deref() == Some(CURRENCY)))
        })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async move {
            let config = config::current();

            Ok(Listing {
                title: config.title,
                description: config.description,
                image: laravel::url::vendor_asset("przelewy24", "przelewy24.svg"),
                sort: config.sort,
            })
        })
    }

    /// The order's payment page: the operator is called there, outside the host's transaction.
    fn checkout_redirect<'a>(&'a self, order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async move {
            let payment = checkout::for_order(order).await?;

            laravel::url::route(payments::show, payment.session())
        })
    }
}
