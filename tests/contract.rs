//! The operator client against a stand-in of the Przelewy24 API: what each answer means, and the
//! method, path and basic authentication of each call.

#![recursion_limit = "256"]

mod common;

use common::*;
use laravel::http::client;
use laravel::testing::prelude::*;
use rusty_register_przelewy24::client::{Answer, Przelewy24Client, RefundAnswer, Registration};
use rusty_register_przelewy24::config;
use rusty_register_przelewy24::protocol::{RefundItem, RefundStatus, TransactionStatus};
use serde_json::json;

fn client() -> Przelewy24Client {
    Przelewy24Client::from_config(&config::current()).expect("credentials are configured")
}

fn registration() -> Registration<'static> {
    Registration {
        session_id: "TEST-1-abc",
        amount: 100,
        description: "Zamówienie 1".to_owned(),
        email: "jan.testowy@example.test".to_owned(),
        client: Some("Jan Testowy".to_owned()),
        url_return: "https://shop.example.test/przelewy24/return/TEST-1-abc".to_owned(),
        url_status: "https://shop.example.test/przelewy24/status".to_owned(),
    }
}

fn refund_item() -> RefundItem {
    RefundItem {
        order_id: 900001,
        session_id: "TEST-1-abc".to_owned(),
        amount: 100,
        description: "Zwrot 1".to_owned(),
    }
}

#[laravel::test(app = common::create)]
async fn registration_answers(app: Application) {
    let _ = &app;
    let http = client::fake()
        .with(
            "p24.mock.test/*",
            client::sequence()
                .push(registered("TOKEN"))
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "Invalid sign", "code": 400 })),
                )
                .push(
                    client::response()
                        .status(500)
                        .json(json!({ "error": "Server error", "code": 500 })),
                )
                .push(client::failed_connection())
                .push(json!({ "data": {} })),
        )
        .prevent_stray_requests();
    let client = client();

    assert_eq!(client.register(registration()).await, Answer::Done("TOKEN".to_owned()));
    assert_eq!(
        client.register(registration()).await,
        Answer::Refused {
            status: 400,
            message: "Invalid sign".to_owned()
        }
    );
    assert!(matches!(client.register(registration()).await, Answer::Unknown(_)));
    assert!(matches!(client.register(registration()).await, Answer::Unknown(_)));
    assert!(matches!(client.register(registration()).await, Answer::Unknown(_)));

    http.assert_sent(|request| {
        let body: serde_json::Value = request.json().unwrap();
        request.method() == laravel::http::Method::POST
            && request.url() == format!("{MOCK}/api/v1/transaction/register")
            && request.has_header("authorization", "Basic MTAwMDAxOmZpY3Rpb25hbC1hcGkta2V5")
            && body["client"] == "Jan Testowy"
            && body["country"] == "PL"
            && body["timeLimit"] == 0
    });
}

#[laravel::test(app = common::create)]
async fn verification_answers(app: Application) {
    let _ = &app;
    let _http = client::fake()
        .with(
            "p24.mock.test/*",
            client::sequence()
                .push(verified())
                .push(json!({ "data": { "status": "error" } }))
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "Incorrect sign" })),
                )
                .push(client::response().status(503)),
        )
        .prevent_stray_requests();
    let client = client();

    assert_eq!(client.verify("TEST-1-abc", 900001, 100).await, Answer::Done(()));
    assert!(matches!(
        client.verify("TEST-1-abc", 900001, 100).await,
        Answer::Refused { status: 200, .. }
    ));
    assert!(matches!(
        client.verify("TEST-1-abc", 900001, 100).await,
        Answer::Refused { status: 400, .. }
    ));
    assert!(matches!(
        client.verify("TEST-1-abc", 900001, 100).await,
        Answer::Unknown(_)
    ));
}

#[laravel::test(app = common::create)]
async fn transaction_by_session(app: Application) {
    let _ = &app;
    let http = client::fake()
        .with(
            "p24.mock.test/*",
            client::sequence()
                .push(json!({ "data": { "orderId": 900001, "status": 2, "amount": 100, "currency": "PLN" } }))
                .push(client::response().status(404).json(json!({ "error": "Not found" }))),
        )
        .prevent_stray_requests();
    let client = client();

    let Answer::Done(Some(transaction)) = client.transaction("TEST-1-abc").await else {
        panic!("a transaction");
    };
    assert_eq!(transaction.status, TransactionStatus::Paid);
    assert_eq!(transaction.order_id, 900001);
    assert_eq!(client.transaction("TEST-1-abc").await, Answer::Done(None));
    http.assert_sent(|request| {
        request.method() == laravel::http::Method::GET
            && request.url() == format!("{MOCK}/api/v1/transaction/by/sessionId/TEST-1-abc")
    });
}

#[laravel::test(app = common::create)]
async fn refund_answers(app: Application) {
    let _ = &app;
    let _http = client::fake()
        .with(
            "p24.mock.test/*",
            client::sequence()
                .push(
                    client::response()
                        .status(201)
                        .json(json!({ "data": [{ "status": true, "message": "success" }] })),
                )
                .push(
                    client::response()
                        .status(201)
                        .json(json!({ "data": [{ "status": false, "message": "refused" }] })),
                )
                .push(
                    client::response()
                        .status(409)
                        .json(json!({ "error": [{ "message": "Transaction not found" }] })),
                )
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "Request already exists" })),
                )
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "Concurent call" })),
                )
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "Invalid input parameters" })),
                )
                .push(
                    client::response()
                        .status(401)
                        .json(json!({ "error": "Incorrect authentication" })),
                )
                .push(client::failed_connection()),
        )
        .prevent_stray_requests();
    let client = client();
    let refund = async || client.refund("request", "uuid", refund_item(), None).await;

    assert_eq!(refund().await, RefundAnswer::Accepted("success".to_owned()));
    assert_eq!(refund().await, RefundAnswer::Rejected("refused".to_owned()));
    assert_eq!(
        refund().await,
        RefundAnswer::Rejected("Transaction not found".to_owned())
    );
    assert!(matches!(refund().await, RefundAnswer::Unknown(_)));
    assert!(matches!(refund().await, RefundAnswer::Unknown(_)));
    assert!(matches!(refund().await, RefundAnswer::Failed(_)));
    assert!(matches!(refund().await, RefundAnswer::Failed(_)));
    assert!(matches!(refund().await, RefundAnswer::Unknown(_)));
}

#[laravel::test(app = common::create)]
async fn refunds_of_a_transaction(app: Application) {
    let _ = &app;
    let _http = client::fake()
        .with(
            "p24.mock.test/api/v1/refund/by/orderId/900001",
            json!({ "data": { "refunds": [
                { "requestId": "a", "amount": 100, "status": 1 },
                { "requestId": "b", "amount": 50, "status": 3 },
            ] } }),
        )
        .with(
            "p24.mock.test/api/v1/refund/by/orderId/900002",
            client::response().status(404),
        )
        .prevent_stray_requests();
    let client = client();

    let Answer::Done(refunds) = client.refunds(900001).await else {
        panic!("refunds");
    };
    assert_eq!(refunds.len(), 2);
    assert_eq!(refunds[1].status, RefundStatus::AwaitingApproval);
    assert_eq!(client.refunds(900002).await, Answer::Done(Vec::new()));
}

#[laravel::test(app = common::create)]
async fn the_payment_page_and_access_check(app: Application) {
    let _ = &app;
    let _http = client::fake()
        .with("p24.mock.test/api/v1/testAccess", json!({ "data": true }))
        .prevent_stray_requests();
    let client = client();

    assert_eq!(client.payment_page("T"), format!("{MOCK}/trnRequest/T"));
    assert_eq!(client.test_access().await, Answer::Done(()));
}
