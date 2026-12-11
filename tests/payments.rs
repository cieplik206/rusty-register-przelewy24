//! Paying a placed order: one order and one registration per cart, the return that settles
//! nothing, and the notification that settles once after `transaction/verify`.

#![recursion_limit = "256"]

mod common;

use common::*;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::sales::Order;
use rusty_register_przelewy24::models::{Notification as Received, Payment, Registration, Settlement};
use rusty_register_przelewy24::protocol::Notification;
use serde_json::json;

fn operator() -> client::HttpFake {
    client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-A"))
        .with("p24.mock.test/api/v1/transaction/verify", verified())
        .prevent_stray_requests()
}

async fn notify(app: &Application, notification: &Notification) -> TestResponse {
    app.post("/przelewy24/status")
        .json(notification_body(notification))
        .await
}

#[laravel::test(app = common::create)]
async fn checkout_places_one_pending_order_and_registers_it_once(app: Application) {
    let http = operator();
    let product = simple_product(&app, 100.0).await;
    let shopper = Shopper::new(&app);
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 1).await;

    let response = shopper.get("/przelewy24/redirect").await;
    let payment = payment_of_cart(cart_id).await;
    response.assert_redirect_contains(&format!("/przelewy24/pay/{}", payment.session()));

    for _ in 0..2 {
        shopper
            .get(format!("/przelewy24/pay/{}", payment.session()))
            .await
            .assert_redirect_to(format!("{MOCK}/trnRequest/TOKEN-A"));
    }
    // The checkout's button clicked again, after the cart was turned into the order.
    shopper
        .get("/przelewy24/redirect")
        .await
        .assert_redirect_contains(payment.session());

    assert_eq!(sent_to(&http, "transaction/register"), 1);
    http.assert_sent(|request| {
        let body: serde_json::Value = request.json().unwrap();
        request.url().ends_with("/api/v1/transaction/register")
            && body["amount"] == 10000
            && body["currency"] == "PLN"
            && body["merchantId"] == MERCHANT_ID
            && body["posId"] == POS_ID
            && body["sessionId"] == payment.session()
            && body["urlStatus"].as_str().unwrap().ends_with("/przelewy24/status")
    });

    let order = order_of(&payment).await;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(payment.amount, 10000);
    assert_eq!(Order::query().count().await.unwrap(), 1);
}

#[laravel::test(app = common::create)]
async fn a_lost_registration_answer_keeps_the_session_and_is_retried_safely(app: Application) {
    let http = client::fake()
        .with(
            "p24.mock.test/api/v1/transaction/register",
            client::sequence()
                .push(client::failed_connection())
                .push(registered("TOKEN-B")),
        )
        .with(
            "p24.mock.test/api/v1/transaction/by/sessionId/*",
            client::response()
                .status(404)
                .json(json!({ "error": "Transaction not found", "code": 404 })),
        )
        .prevent_stray_requests();
    let product = simple_product(&app, 59.99).await;
    let shopper = Shopper::new(&app);
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 1).await;
    shopper.get("/przelewy24/redirect").await;
    let payment = payment_of_cart(cart_id).await;

    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_ok()
        .assert_see("czeka na płatność");

    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_redirect_to(format!("{MOCK}/trnRequest/TOKEN-B"));

    assert_eq!(sent_to(&http, "transaction/register"), 2);
    assert_eq!(sent_to(&http, "transaction/by/sessionId"), 1);
    let sessions: Vec<String> = http
        .sent()
        .iter()
        .filter(|request| request.url().contains("transaction/register"))
        .map(|request| {
            request.json::<serde_json::Value>().unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(sessions, vec![payment.session().to_owned(); 2]);

    let outcomes: Vec<String> = Registration::query()
        .filter(Registration::payment_id.eq(payment.id))
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|registration| registration.outcome)
        .collect();
    assert_eq!(outcomes, ["unknown", "registered"]);
    assert_eq!(Order::query().count().await.unwrap(), 1);
}

#[laravel::test(app = common::create)]
async fn a_session_the_operator_already_holds_money_for_is_not_registered_again(app: Application) {
    let http = client::fake()
        .with(
            "p24.mock.test/api/v1/transaction/register",
            client::sequence()
                .push(client::failed_connection())
                .push(registered("TOKEN-C")),
        )
        .with(
            "p24.mock.test/api/v1/transaction/by/sessionId/*",
            json!({ "data": { "orderId": 777, "status": 2, "amount": 4000, "currency": "PLN" } }),
        )
        .prevent_stray_requests();
    let shopper = Shopper::new(&app);
    let product = simple_product(&app, 40.0).await;
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 1).await;
    shopper.get("/przelewy24/redirect").await;
    let payment = payment_of_cart(cart_id).await;

    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_ok();
    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_ok();

    assert_eq!(sent_to(&http, "transaction/register"), 1);
    assert!(fresh_payment(&payment).await.redirect_url.is_none());
}

#[laravel::test(app = common::create)]
async fn coming_back_before_the_notification_keeps_the_order_waiting(app: Application) {
    let _http = operator();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 100.0).await;

    shopper
        .get(format!("/przelewy24/return/{}", payment.session()))
        .await
        .assert_ok()
        .assert_see("czeka na płatność");

    let order = order_of(&payment).await;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert!(transactions_of(&order).await.is_empty());
    assert!(invoices_of(&order).await.is_empty());
    assert!(fresh_payment(&payment).await.is_pending());
}

#[laravel::test(app = common::create)]
async fn a_verified_notification_settles_the_order_once(app: Application) {
    let http = operator();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 123.45).await;
    let notification = notification(&payment, 900_001);

    notify(&app, &notification)
        .await
        .assert_ok()
        .assert_json_path("status", "settled");
    notify(&app, &notification)
        .await
        .assert_ok()
        .assert_json_path("status", "duplicate");
    notify(&app, &notification).await.assert_ok();

    let order = order_of(&payment).await;
    let transactions = transactions_of(&order).await;
    let invoices = invoices_of(&order).await;
    assert_eq!(transactions.len(), 1);
    assert_eq!(invoices.len(), 1);
    assert_eq!(transactions[0].transaction_id, "900001");
    assert_eq!(transactions[0].invoice_id, invoices[0].id);
    assert_eq!(
        transactions[0].amount,
        Some("123.45".parse::<laravel::numeric::Decimal>().unwrap())
    );
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));
    assert_eq!(sent_to(&http, "transaction/verify"), 1);
    http.assert_sent(|request| {
        let body: serde_json::Value = request.json().unwrap();
        request.url().ends_with("/api/v1/transaction/verify")
            && request.method() == laravel::http::Method::PUT
            && body["orderId"] == 900_001
            && body["amount"] == 12345
    });

    let payment = fresh_payment(&payment).await;
    assert_eq!(payment.status, Payment::PAID);
    assert_eq!(payment.p24_order_id, Some(900_001));
    assert_eq!(Settlement::query().count().await.unwrap(), 1);

    // The customer coming back now sees the confirmation.
    shopper
        .get(format!("/przelewy24/return/{}", payment.session()))
        .await
        .assert_redirect_contains("/checkout/onepage/success");

    eprintln!(
        "evidence settled: order={} p24_order=900001 transaction={} invoice={} amount=12345 grosze status={:?}",
        order.increment_id, transactions[0].id, invoices[0].id, order.status
    );
}

#[laravel::test(app = common::create)]
async fn notifications_that_do_not_match_the_payment_have_no_financial_effect(app: Application) {
    let http = client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-D"))
        .with(
            "p24.mock.test/api/v1/transaction/verify",
            client::response()
                .status(400)
                .json(json!({ "error": "Incorrect sign", "code": 400 })),
        )
        .prevent_stray_requests();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 80.0).await;
    let good = notification(&payment, 900_002);

    let mut bad_sign = good.clone();
    bad_sign.sign = "0".repeat(96);
    notify(&app, &bad_sign)
        .await
        .assert_status(400)
        .assert_json_path("status", "bad_signature");

    let mut wrong_pos = good.clone();
    wrong_pos.pos_id = 999;
    notify(&app, &resign(wrong_pos))
        .await
        .assert_status(400)
        .assert_json_path("status", "wrong_account");

    let mut wrong_currency = good.clone();
    wrong_currency.currency = "EUR".to_owned();
    notify(&app, &resign(wrong_currency))
        .await
        .assert_status(400)
        .assert_json_path("status", "wrong_currency");

    let mut wrong_amount = good.clone();
    wrong_amount.amount -= 1;
    wrong_amount.origin_amount -= 1;
    notify(&app, &resign(wrong_amount))
        .await
        .assert_status(400)
        .assert_json_path("status", "wrong_amount");

    let mut unknown_session = good.clone();
    unknown_session.session_id = "TEST-unknown".to_owned();
    notify(&app, &resign(unknown_session)).await.assert_status(404);

    // Signed and matching, but the operator does not confirm it.
    notify(&app, &good)
        .await
        .assert_status(400)
        .assert_json_path("status", "verify_refused");

    assert_eq!(sent_to(&http, "transaction/verify"), 1);
    let order = order_of(&payment).await;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert!(transactions_of(&order).await.is_empty());
    assert!(invoices_of(&order).await.is_empty());
    assert!(fresh_payment(&payment).await.is_pending());
    assert_eq!(Settlement::query().count().await.unwrap(), 0);
    assert_eq!(Received::query().count().await.unwrap(), 6);
}

#[laravel::test(app = common::create)]
async fn an_unanswered_verify_settles_nothing_and_lets_the_operator_notify_again(app: Application) {
    let http = client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-E"))
        .with(
            "p24.mock.test/api/v1/transaction/verify",
            client::sequence().push(client::failed_connection()).push(verified()),
        )
        .prevent_stray_requests();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 10.0).await;
    let notification = notification(&payment, 900_003);

    notify(&app, &notification).await.assert_status(502);
    assert!(transactions_of(&order_of(&payment).await).await.is_empty());

    notify(&app, &notification)
        .await
        .assert_ok()
        .assert_json_path("status", "settled");
    assert_eq!(transactions_of(&order_of(&payment).await).await.len(), 1);
    assert_eq!(sent_to(&http, "transaction/verify"), 2);
}

#[laravel::test(app = common::create)]
async fn another_operator_order_for_a_paid_session_is_a_conflict(app: Application) {
    let _http = operator();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 10.0).await;

    notify(&app, &notification(&payment, 900_004)).await.assert_ok();
    notify(&app, &notification(&payment, 900_005)).await.assert_status(409);

    assert_eq!(transactions_of(&order_of(&payment).await).await.len(), 1);
}

#[laravel::test(app = common::create)]
async fn payment_after_a_manual_invoice_joins_that_invoice(app: Application) {
    let _http = operator();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 50.0).await;
    let order = order_of(&payment).await;
    let item = order.items().get().await.unwrap().remove(0);
    let admin = admin().await;

    app.post(format!("/admin/sales/invoices/create/{}", order.id))
        .with_session(admin_session(&admin))
        .json(json!({ "invoice": { "items": { item.id.to_string(): 1 } } }))
        .await
        .assert_redirect();
    let invoices = invoices_of(&order).await;
    assert_eq!(invoices.len(), 1);
    let status_after_invoice = fresh_order(&order).await.status;

    notify(&app, &notification(&payment, 900_006)).await.assert_ok();

    let transactions = transactions_of(&order).await;
    assert_eq!(invoices_of(&order).await.len(), 1);
    assert_eq!(transactions.len(), 1);
    assert_eq!(transactions[0].invoice_id, invoices[0].id);
    assert_eq!(
        fresh_order(&order).await.status,
        status_after_invoice.or(Some(Order::STATUS_PROCESSING.to_owned()))
    );
}

#[laravel::test(app = common::create)]
async fn payment_after_cancellation_is_kept_to_reconcile_and_the_order_stays_canceled(app: Application) {
    let _http = operator();
    let shopper = Shopper::new(&app);
    let payment = placed_and_registered(&app, &shopper, 70.0).await;
    let order = order_of(&payment).await;
    let admin = admin().await;

    app.post(format!("/admin/sales/orders/cancel/{}", order.id))
        .with_session(admin_session(&admin))
        .await
        .assert_redirect();
    assert_eq!(
        fresh_order(&order).await.status.as_deref(),
        Some(Order::STATUS_CANCELED)
    );

    notify(&app, &notification(&payment, 900_007))
        .await
        .assert_ok()
        .assert_json_path("status", "reconcile");
    notify(&app, &notification(&payment, 900_007))
        .await
        .assert_ok()
        .assert_json_path("status", "duplicate");

    assert_eq!(
        fresh_order(&order).await.status.as_deref(),
        Some(Order::STATUS_CANCELED)
    );
    assert!(transactions_of(&order).await.is_empty());
    assert!(invoices_of(&order).await.is_empty());
    let payment = fresh_payment(&payment).await;
    assert_eq!(payment.status, Payment::RECONCILE);
    let settlement = Settlement::query().first_or_fail().await.unwrap();
    assert_eq!(
        (settlement.kind.as_str(), settlement.amount, settlement.order_id),
        ("reconcile", 7000, order.id)
    );

    shopper
        .get(format!("/przelewy24/return/{}", payment.session()))
        .await
        .assert_ok()
        .assert_see("anulowane");
    // Nothing left to pay: no new registration for a canceled order.
    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_ok();
}
