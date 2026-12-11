//! Refunds of Przelewy24 payments through the host's own refund screen: partial refunds and the
//! rest, a refund beyond what was paid, operator refusals, lost answers, job re-runs and restarts.

#![recursion_limit = "256"]

mod common;

use common::*;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, Refund};
use rusty_register_przelewy24::models::{Payment, RefundRequest};
use rusty_register_przelewy24::protocol::RefundNotification;
use rusty_register_przelewy24::refunds;
use serde_json::{Value, json};

const P24_ORDER: i64 = 950_001;

fn accepted() -> Value {
    json!({ "data": [{ "orderId": P24_ORDER, "sessionId": "x", "amount": 0, "description": "", "status": true, "message": "success" }], "responseCode": 0 })
}

fn listed(request_id: &str, amount: i64, status: i64) -> Value {
    json!({ "data": { "orderId": P24_ORDER, "sessionId": "x", "amount": 0, "currency": "PLN", "refunds": [
        { "batchId": 1, "requestId": request_id, "date": "2026-12-10 10:00:00", "login": "api", "description": "", "status": status, "amount": amount }
    ] }, "responseCode": 0 })
}

/// An order of two items at 50 zł, paid and settled through a verified notification.
async fn paid_order(app: &Application) -> (Payment, Order) {
    let product = simple_product(app, 50.0).await;
    let shopper = Shopper::new(app);
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 2).await;
    shopper.get("/przelewy24/redirect").await.assert_redirect();
    let payment = payment_of_cart(cart_id).await;
    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_redirect();

    app.post("/przelewy24/status")
        .json(notification_body(&notification(&payment, P24_ORDER)))
        .await
        .assert_ok();

    let payment = fresh_payment(&payment).await;
    assert_eq!(payment.status, Payment::PAID);
    let order = order_of(&payment).await;
    (payment, order)
}

async fn refund_items(app: &Application, order: &Order, qty: i64, adjustment: f64) -> TestResponse {
    let item = order.items().get().await.unwrap().remove(0);
    let items = if qty > 0 {
        json!({ item.id.to_string(): qty })
    } else {
        json!({})
    };

    app.post(format!("/admin/sales/refunds/create/{}", order.id))
        .with_session(admin_session(&admin().await))
        .json(json!({ "refund": {
            "items": items, "shipping": 0, "adjustment_refund": adjustment, "adjustment_fee": 0,
        } }))
        .await
}

async fn requests() -> Vec<RefundRequest> {
    RefundRequest::query().order_by(RefundRequest::id).get().await.unwrap()
}

fn operator(refund: impl Into<client::FakeHandler>) -> client::HttpFake {
    client::fake()
        .with("p24.mock.test/api/v1/transaction/register", registered("TOKEN-R"))
        .with("p24.mock.test/api/v1/transaction/verify", verified())
        .with("p24.mock.test/api/v1/transaction/refund", refund)
        .prevent_stray_requests()
}

#[laravel::test(app = common::create)]
async fn a_partial_refund_and_then_the_rest_are_each_sent_once(app: Application) {
    let http = operator(client::response().status(201).json(accepted()));
    let (payment, order) = paid_order(&app).await;

    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();

    let requests = requests().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.status == RefundRequest::ACCEPTED && request.amount == 5000)
    );
    assert_ne!(requests[0].request_id, requests[1].request_id);
    assert_eq!(refunds::held(payment.id).await.unwrap(), 10000);
    assert_eq!(sent_to(&http, "transaction/refund"), 2);
    http.assert_sent(|request| {
        let body: Value = request.json().unwrap();
        request.method() == laravel::http::Method::POST
            && request.url().ends_with("/api/v1/transaction/refund")
            && body["requestId"] == requests[0].request_id
            && body["refundsUuid"] == requests[0].refunds_uuid
            && body["refunds"][0]["orderId"] == P24_ORDER
            && body["refunds"][0]["sessionId"] == payment.session()
            && body["refunds"][0]["amount"] == 5000
    });

    let core_refunds = Refund::query()
        .filter(Refund::order_id.eq(order.id))
        .get()
        .await
        .unwrap();
    assert_eq!(core_refunds.len(), 2);
    assert_eq!(requests[0].refund_id, Some(core_refunds[0].id));
    eprintln!(
        "evidence refunds: order={} requests={:?} amounts=[5000, 5000] states={:?}",
        order.increment_id,
        requests
            .iter()
            .map(|request| request.request_id.clone())
            .collect::<Vec<_>>(),
        requests
            .iter()
            .map(|request| request.status.clone())
            .collect::<Vec<_>>(),
    );
}

#[laravel::test(app = common::create)]
async fn a_refund_beyond_what_was_paid_is_refused_with_the_host_refund(app: Application) {
    use rusty_register::sales::refunds::{NewRefund, NewRefundItems, create};

    let http = operator(client::response().status(201).json(accepted()));
    let (payment, order) = paid_order(&app).await;
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let item = order.items().get().await.unwrap().remove(0);

    // The host's admin screen caps a refund itself.
    let capped = refund_items(&app, &order, 1, 10.0).await;
    capped.assert_redirect();
    assert!(capped.session("error").is_some());

    // The host's refund operation (which RMA and other callers use) does not: the package refuses
    // 60 zł when 50 zł of the payment is left, and the whole host refund rolls back.
    rusty_register::support::core::load().await.unwrap();
    let refused = create(NewRefund {
        order_id: order.id,
        refund: NewRefundItems {
            items: vec![(item.id, 1)],
            shipping: 0.0,
            adjustment_refund: 10.0,
            adjustment_fee: 0.0,
        },
    })
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains("przekracza kwotę możliwą do zwrotu"),
        "{refused}"
    );

    assert_eq!(
        Refund::query()
            .filter(Refund::order_id.eq(order.id))
            .count()
            .await
            .unwrap(),
        1
    );
    assert_eq!(requests().await.len(), 1);
    assert_eq!(refunds::held(payment.id).await.unwrap(), 5000);

    // The rest fits.
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    assert_eq!(requests().await.len(), 2);
    assert_eq!(refunds::held(payment.id).await.unwrap(), 10000);
    assert_eq!(sent_to(&http, "transaction/refund"), 2);
}

#[laravel::test(app = common::create)]
async fn running_the_job_again_only_asks_the_operator(app: Application) {
    let http = operator(client::response().status(201).json(accepted()));
    let (_, order) = paid_order(&app).await;
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let request = requests().await.remove(0);

    let http = http.with(
        "p24.mock.test/api/v1/refund/by/orderId/*",
        listed(&request.request_id, 5000, 1),
    );
    let again = refunds::advance(request.id).await.unwrap();
    let once_more = refunds::advance(request.id).await.unwrap();

    assert_eq!(again.status, RefundRequest::COMPLETED);
    assert_eq!(once_more.status, RefundRequest::COMPLETED);
    assert!(again.completed_at.is_some());
    assert_eq!(sent_to(&http, "transaction/refund"), 1);
    assert_eq!(sent_to(&http, "refund/by/orderId"), 1);
}

#[laravel::test(app = common::create)]
async fn an_operator_refusal_releases_the_amount(app: Application) {
    let http =
        operator(client::response().status(409).json(
            json!({ "error": [{ "message": "Insufficient funds available", "orderId": P24_ORDER }], "code": 409 }),
        ));
    let (payment, order) = paid_order(&app).await;

    refund_items(&app, &order, 1, 0.0).await.assert_redirect();

    let request = requests().await.remove(0);
    assert_eq!(request.status, RefundRequest::REJECTED);
    assert_eq!(
        request.operator_message.as_deref(),
        Some("Insufficient funds available")
    );
    assert_eq!(refunds::held(payment.id).await.unwrap(), 0);
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::REJECTED
    );
    assert_eq!(sent_to(&http, "transaction/refund"), 1);
}

#[laravel::test(app = common::create)]
async fn a_lost_answer_is_never_resent_blindly(app: Application) {
    let http = operator(
        client::sequence().push(client::failed_connection()).push(
            client::response()
                .status(400)
                .json(json!({ "error": "Request already exists", "code": 400 })),
        ),
    );
    let (payment, order) = paid_order(&app).await;

    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let request = requests().await.remove(0);
    assert_eq!(request.status, RefundRequest::UNKNOWN);
    assert_eq!(refunds::held(payment.id).await.unwrap(), 5000);

    // The operator does not list it yet: it stays unknown and nothing is sent.
    let http = http.with(
        "p24.mock.test/api/v1/refund/by/orderId/*",
        client::sequence()
            .push(
                client::response()
                    .status(404)
                    .json(json!({ "error": "Not found", "code": 404 })),
            )
            .push(
                client::response()
                    .status(404)
                    .json(json!({ "error": "Not found", "code": 404 })),
            )
            .push(listed(&request.request_id, 5000, 2))
            .push(listed(&request.request_id, 5000, 1)),
    );
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::UNKNOWN
    );
    assert_eq!(sent_to(&http, "transaction/refund"), 1);

    // Long after, still unknown to the operator: queued again under the same request id, which
    // the operator refuses to take twice.
    app.travel(31.minutes());
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::QUEUED
    );
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::UNKNOWN
    );
    let bodies: Vec<Value> = http
        .sent()
        .iter()
        .filter(|sent| sent.url().contains("transaction/refund"))
        .map(|sent| sent.json().unwrap())
        .collect();
    assert_eq!(bodies.len(), 2);
    assert!(bodies.iter().all(|body| body["requestId"] == request.request_id));

    // The operator's list then settles it: taken, then done.
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::ACCEPTED
    );
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::COMPLETED
    );
}

#[laravel::test(app = common::create)]
async fn a_send_interrupted_by_a_restart_is_reconciled_not_resent(app: Application) {
    let http = operator(client::failed_connection());
    let (_, order) = paid_order(&app).await;
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let mut request = requests().await.remove(0);
    laravel::model::update!(request {
        status: RefundRequest::SENDING.to_owned()
    })
    .await
    .unwrap();

    let http = http.with(
        "p24.mock.test/api/v1/refund/by/orderId/*",
        listed(&request.request_id, 5000, 3),
    );
    let request = refunds::advance(request.id).await.unwrap();

    assert_eq!(request.status, RefundRequest::ACCEPTED);
    assert_eq!(sent_to(&http, "transaction/refund"), 1);
}

#[laravel::test(app = common::create)]
async fn the_refund_notification_confirms_the_refund(app: Application) {
    let _http = operator(client::response().status(201).json(accepted()));
    let (payment, order) = paid_order(&app).await;
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let request = requests().await.remove(0);

    let mut notification = RefundNotification {
        order_id: P24_ORDER,
        session_id: payment.session().to_owned(),
        merchant_id: MERCHANT_ID,
        request_id: request.request_id.clone(),
        refunds_uuid: request.refunds_uuid.clone(),
        amount: 5000,
        currency: "PLN".to_owned(),
        timestamp: 1_765_360_800,
        status: 0,
        sign: String::new(),
    };
    let mut forged = notification.clone();
    forged.sign = "0".repeat(96);
    app.post("/przelewy24/refunds/status")
        .json(serde_json::to_value(&forged).unwrap())
        .await
        .assert_status(400);

    notification.sign = notification.expected_sign(CRC);
    app.post("/przelewy24/refunds/status")
        .json(serde_json::to_value(&notification).unwrap())
        .await
        .assert_ok();

    let request = requests().await.remove(0);
    assert_eq!(request.status, RefundRequest::COMPLETED);
}

#[laravel::test(app = common::create)]
async fn staff_see_each_refund_with_its_amount_request_id_and_state(app: Application) {
    let _http = operator(client::response().status(201).json(accepted()));
    let (_, order) = paid_order(&app).await;
    refund_items(&app, &order, 1, 0.0).await.assert_redirect();
    let request = requests().await.remove(0);

    app.get("/admin/przelewy24/refunds")
        .with_session(admin_session(&admin().await))
        .await
        .assert_ok()
        .assert_see(&request.request_id)
        .assert_see("50,00 zł")
        .assert_see("zlecenie przyjęte przez operatora");

    app.get("/admin/przelewy24/refunds").await.assert_redirect();
}

#[laravel::test(app = common::create_without_credentials)]
async fn without_credentials_a_refund_waits_unsent(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let product = simple_product(&app, 50.0).await;
    let cart_id = Shopper::new(&app).cart_ready_for_payment(&product, 1).await;
    // An order paid while the key was still configured: checkout no longer offers the method, so
    // the earlier selection is written as checkout wrote it then.
    laravel::model::create!(rusty_register::models::checkout::CartPayment {
        method: "przelewy24",
        method_title: Some("Przelewy24".to_owned()),
        cart_id: Some(cart_id),
    })
    .await
    .unwrap();
    rusty_register::support::core::load().await.unwrap();
    rusty_register_przelewy24::checkout::place(cart_id).await.unwrap();
    let mut payment = payment_of_cart(cart_id).await;
    let order = order_of(&payment).await;
    let item = order.items().get().await.unwrap().remove(0);
    app.post(format!("/admin/sales/invoices/create/{}", order.id))
        .with_session(admin_session(&admin().await))
        .json(json!({ "invoice": { "items": { item.id.to_string(): 1 } } }))
        .await
        .assert_redirect();
    laravel::model::update!(payment {
        status: Payment::PAID.to_owned(),
        p24_order_id: Some(P24_ORDER),
    })
    .await
    .unwrap();

    refund_items(&app, &order, 1, 0.0).await.assert_redirect();

    let request = requests().await.remove(0);
    assert_eq!(request.status, RefundRequest::QUEUED);
    assert!(request.last_error.is_some());
    assert_eq!(
        refunds::advance(request.id).await.unwrap().status,
        RefundRequest::QUEUED
    );
    http.assert_nothing_sent();
}
