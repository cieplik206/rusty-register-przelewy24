//! The way from the cart to the payment: cart and "buy now" semantics kept, a refused cart sent
//! back to checkout, the method switched off or without credentials, the local simulator, and
//! the purchase through the storefront's own checkout and its payment gateway registry.

#![recursion_limit = "256"]

mod common;

use common::*;
use laravel::http::client;
use laravel::testing::prelude::*;
use rusty_register::models::sales::Order;
use rusty_register_przelewy24::method;
use rusty_register_przelewy24::models::Payment;
use serde_json::json;

#[laravel::test(app = common::create)]
async fn a_buy_now_cart_places_one_order_however_often_the_redirect_is_opened(app: Application) {
    let _http = client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-BN"))
        .prevent_stray_requests();
    let product = simple_product(&app, 25.0).await;
    let shopper = Shopper::new(&app);

    let added = shopper
        .post_json(
            "/api/checkout/cart",
            json!({ "product_id": product.id, "quantity": 1, "is_buy_now": 1 }),
        )
        .await;
    added.assert_ok();
    let cart_id = added.json()["data"]["id"].as_u64().unwrap() as u32;
    let token = rusty_register::checkout::cart::buy_now_token(cart_id).unwrap();
    let with_token = |uri: &str| format!("{uri}?buy_now={}", urlencode(&token));

    let address = json!({
        "first_name": "Jan", "last_name": "Testowy", "email": "jan.testowy@example.test",
        "address": ["ul. Przykładowa 1"], "city": "Testowo", "postcode": "00-000",
        "phone": "000000000", "country": "US", "state": "CA",
    });
    let mut billing = address.clone();
    billing["use_for_shipping"] = json!(true);
    shopper
        .post_json(
            with_token("/api/checkout/onepage/addresses"),
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();
    shopper
        .post_json(
            with_token("/api/checkout/onepage/shipping-methods"),
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .assert_ok();
    shopper
        .post_json(
            with_token("/api/checkout/onepage/payment-methods"),
            json!({ "payment": { "method": "przelewy24" } }),
        )
        .await
        .assert_ok();

    let mut locations = Vec::new();
    for _ in 0..3 {
        let response = shopper.get(with_token("/przelewy24/redirect")).await;
        response.assert_redirect();
        locations.push(response.header("location").unwrap().to_owned());
    }

    let payment = payment_of_cart(cart_id).await;
    assert!(
        locations
            .iter()
            .all(|location| location.ends_with(&format!("/przelewy24/pay/{}", payment.session())))
    );
    assert_eq!(Order::query().count().await.unwrap(), 1);
    assert_eq!(order_of(&payment).await.cart_id, Some(cart_id as i32));
}

#[laravel::test(app = common::create)]
async fn a_cart_out_of_stock_goes_back_to_checkout_naming_the_product(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    shopper.cart_paying_with_przelewy24(&product, 1).await;

    save_product(&app, &product, 30.0, 0).await;

    let response = shopper.get("/przelewy24/redirect").await;

    response.assert_redirect_contains("/checkout/onepage");
    let error = response
        .session("error")
        .and_then(|error| error.as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        error.contains("Produkt testowy"),
        "the refusal names the product: {error}"
    );
    assert_eq!(Order::query().count().await.unwrap(), 0);
    assert!(
        Payment::query()
            .filter(Payment::order_id.is_not_null())
            .first()
            .await
            .unwrap()
            .is_none()
    );
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create_disabled)]
async fn a_switched_off_method_is_not_offered_and_places_nothing(app: Application) {
    let http = client::fake().prevent_stray_requests();
    assert!(!method::is_available());

    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    shopper.cart_ready_for_payment(&product, 1).await;

    shopper
        .get("/przelewy24/redirect")
        .await
        .assert_redirect_contains("/checkout/onepage");

    assert_eq!(Order::query().count().await.unwrap(), 0);
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create_without_credentials)]
async fn a_missing_key_switches_the_method_off(app: Application) {
    let _ = &app;
    assert!(!method::is_available());
}

#[laravel::test(app = common::create)]
async fn the_method_is_described_for_checkout(app: Application) {
    let _ = &app;
    assert!(method::is_available());

    let entry = method::entry();
    assert_eq!(entry["method"], "przelewy24");
    assert_eq!(entry["method_title"], "Przelewy24");
    assert!(
        entry["image"]
            .as_str()
            .unwrap()
            .contains("/vendor/przelewy24/przelewy24.svg")
    );
    assert!(method::redirect_url().unwrap().ends_with("/przelewy24/redirect"));

    app.get("/vendor/przelewy24/przelewy24.svg").await.assert_ok();
}

#[laravel::test(app = common::create)]
async fn the_checkout_page_carries_the_method_note_through_the_render_event(app: Application) {
    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    shopper.cart_ready_for_payment(&product, 1).await;

    shopper
        .get("/checkout/onepage")
        .await
        .assert_ok()
        .assert_see("v-if=\"payment.method === 'przelewy24'\"")
        .assert_see("Po złożeniu zamówienia przejdziesz na stronę płatności Przelewy24.");
}

#[laravel::test(app = common::create_simulator)]
async fn the_simulator_practises_the_return_without_settling_anything(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let product = simple_product(&app, 45.0).await;
    let shopper = Shopper::new(&app);
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 1).await;
    shopper.get("/przelewy24/redirect").await.assert_redirect();
    let payment = payment_of_cart(cart_id).await;

    let pay = shopper.get(format!("/przelewy24/pay/{}", payment.session())).await;
    pay.assert_redirect_contains("/przelewy24/simulator/");
    let simulator = pay.header("location").unwrap().to_owned();

    shopper
        .get(&simulator)
        .await
        .assert_ok()
        .assert_see("Symulator Przelewy24");
    // Without the signature the page does not open.
    shopper
        .get(format!("/przelewy24/simulator/{}", payment.session()))
        .await
        .assert_status(403);

    shopper
        .send(app.post(&simulator).form(json!({ "result": "paid" })))
        .await
        .assert_redirect_contains(&format!("/przelewy24/return/{}", payment.session()));

    shopper
        .get(format!("/przelewy24/return/{}", payment.session()))
        .await
        .assert_ok()
        .assert_see("symulowana płatność niczego nie rozlicza");

    let order = order_of(&payment).await;
    let payment = fresh_payment(&payment).await;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert!(payment.is_pending());
    assert!(payment.simulated_at.is_some());
    assert!(transactions_of(&order).await.is_empty());
    assert!(invoices_of(&order).await.is_empty());
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn the_simulator_is_closed_outside_simulator_mode(app: Application) {
    let _http = client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-S"))
        .prevent_stray_requests();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 10.0).await;
    let signed = laravel::url::signed_route(
        rusty_register_przelewy24::http::handlers::simulator::show,
        payment.session(),
    )
    .unwrap();

    shopper.get(&signed).await.assert_status(404);
}

/// The purchase through the host's own checkout: listed, chosen,
/// placed once by `orders.store` and sent to the package's payment page.
#[laravel::test(app = common::create)]
async fn checkout_offers_and_places_the_method_through_the_host(app: Application) {
    let http = client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-H"))
        .prevent_stray_requests();
    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    let cart_id = shopper.cart_ready_for_payment(&product, 1).await;

    let listed = shopper
        .post_json(
            "/api/checkout/onepage/shipping-methods",
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .text();
    assert!(
        listed.contains("\"przelewy24\""),
        "the host does not list the method: {listed}"
    );

    shopper
        .post_json(
            "/api/checkout/onepage/payment-methods",
            json!({ "payment": { "method": "przelewy24" } }),
        )
        .await
        .assert_ok();
    let placed = shopper.post_json("/api/checkout/onepage/orders", json!({})).await;
    placed.assert_ok();
    let redirect = placed.json()["data"]["redirect_url"].as_str().unwrap().to_owned();

    let payment = payment_of_cart(cart_id).await;
    assert!(
        redirect.ends_with(&format!("/przelewy24/pay/{}", payment.session())),
        "{redirect}"
    );
    let order = order_of(&payment).await;
    assert_eq!(order.status.as_deref(), Some("pending_payment"));
    assert!(http.sent().is_empty(), "placing the order called the operator");

    shopper
        .get(redirect)
        .await
        .assert_redirect_to(format!("{MOCK}/trnRequest/TOKEN-H"));
    assert_eq!(sent_to(&http, "transaction/register"), 1);
}

/// Switched off, the registry neither lists the method nor lets a customer choose it.
#[laravel::test(app = common::create_disabled)]
async fn a_switched_off_method_is_not_offered_through_the_host(app: Application) {
    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    shopper.cart_ready_for_payment(&product, 1).await;

    let listed = shopper
        .post_json(
            "/api/checkout/onepage/shipping-methods",
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .text();
    assert!(!listed.contains("\"przelewy24\""), "{listed}");

    shopper
        .post_json(
            "/api/checkout/onepage/payment-methods",
            json!({ "payment": { "method": "przelewy24" } }),
        )
        .await
        .assert_status(403);
}

/// A buy now cart reaches the payment page with its token, and the payment is the order's one.
#[laravel::test(app = common::create)]
async fn a_buy_now_order_reaches_its_payment_through_the_host(app: Application) {
    let _http = client::fake().prevent_stray_requests();
    let product = simple_product(&app, 30.0).await;
    let shopper = Shopper::new(&app);
    let added = shopper
        .post_json(
            "/api/checkout/cart",
            json!({ "product_id": product.id, "quantity": 1, "is_buy_now": 1 }),
        )
        .await;
    added.assert_ok();
    let cart_id = added.json()["data"]["id"].as_u64().unwrap() as u32;
    let token = rusty_register::checkout::cart::buy_now_token(cart_id).unwrap();
    let with_token = |uri: &str| format!("{uri}?buy_now={}", urlencode(&token));

    let address = json!({
        "first_name": "Jan", "last_name": "Testowy", "email": "jan.testowy@example.test",
        "address": ["ul. Przykładowa 1"], "city": "Testowo", "postcode": "00-000",
        "phone": "000000000", "country": "US", "state": "CA",
    });
    let mut billing = address.clone();
    billing["use_for_shipping"] = json!(true);
    shopper
        .post_json(
            with_token("/api/checkout/onepage/addresses"),
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();
    shopper
        .post_json(
            with_token("/api/checkout/onepage/shipping-methods"),
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .assert_ok();
    shopper
        .post_json(
            with_token("/api/checkout/onepage/payment-methods"),
            json!({ "payment": { "method": "przelewy24" } }),
        )
        .await
        .assert_ok();
    let placed = shopper
        .post_json(with_token("/api/checkout/onepage/orders"), json!({}))
        .await;
    placed.assert_ok();
    let redirect = placed.json()["data"]["redirect_url"].as_str().unwrap().to_owned();

    let payment = payment_of_cart(cart_id).await;
    assert!(
        redirect.contains(&format!("/przelewy24/pay/{}?buy_now=", payment.session())),
        "{redirect}"
    );
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}
