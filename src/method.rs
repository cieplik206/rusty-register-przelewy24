//! The `przelewy24` payment method as checkout lists and selects it: the operations a host's
//! checkout calls for a method it does not know by name.

use serde_json::{Value, json};

use crate::config;
use crate::http::handlers::redirect;

/// The method's code in carts and orders.
pub const CODE: &str = "przelewy24";

/// Whether checkout may offer the method now.
pub fn is_available() -> bool {
    config::current().is_available()
}

/// The method as `Payment::getPaymentMethods()` lists it.
pub fn entry() -> Value {
    let config = config::current();

    json!({
        "method": CODE,
        "method_title": config.title,
        "description": config.description,
        "sort": config.sort,
        "image": laravel::url::vendor_asset("przelewy24", "przelewy24.svg"),
    })
}

/// Where checkout sends the customer once the cart is ready: the page that places the order and
/// opens its payment.
pub fn redirect_url() -> laravel::Result<String> {
    laravel::url::route(redirect::show, ())
}
