//! The package's routes: the redirect checkout hands the customer to, the payment and return
//! pages of a session, the operator's notifications, the local simulator and the refunds page.

pub mod handlers;

use laravel::http::middleware::{PreventRequestForgery, ValidateSignature};
use laravel::routing::Router;
use rusty_register::http::middleware::admin::{bouncer, no_cache};
use rusty_register::http::middleware::shop::cart_buy_now;

use handlers::{admin_refunds, notifications, payments, redirect, refund_notifications, returns, simulator};

pub fn routes(route: &mut Router, admin_url: &str) {
    route.prefix("/przelewy24").group(|route| {
        route.middleware(cart_buy_now).group(|route| {
            route.get("/redirect", redirect::show);
        });

        route.get("/pay/{session}", payments::show);
        route.get("/return/{session}", returns::show);

        route
            .get("/simulator/{session}", simulator::show)
            .middleware(ValidateSignature);
        route
            .post("/simulator/{session}", simulator::store)
            .middleware(ValidateSignature);

        route
            .post("/status", notifications::store)
            .without_middleware::<PreventRequestForgery>();
        route
            .post("/refunds/status", refund_notifications::store)
            .without_middleware::<PreventRequestForgery>();
    });

    let admin = format!("/{}/przelewy24", admin_url.trim_matches('/'));

    route
        .prefix(&admin)
        .middleware(bouncer)
        .middleware(no_cache)
        .group(|route| {
            route.get("/refunds", admin_refunds::index);
            route.post("/refunds/{refund}", admin_refunds::update);
        });
}
