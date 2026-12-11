//! The test application: Rusty Register at the pinned revision with this package installed, a
//! store seeded by the host's installer in złoty, and fictional sandbox credentials pointed at an
//! in-process stand-in of the Przelewy24 API (`client::fake()`), so no test reaches the operator.

#![allow(dead_code)]

use std::sync::Mutex;

use laravel::db::seeder;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use rusty_register::http::auth;
use rusty_register::models::product::Product;
use rusty_register::models::sales::Order;
use rusty_register::models::user::Admin;
use rusty_register_przelewy24::Przelewy24ServiceProvider;
use rusty_register_przelewy24::models::Payment;
use rusty_register_przelewy24::protocol::Notification;
use serde_json::{Value, json};

pub const MERCHANT_ID: i64 = 100001;
pub const POS_ID: i64 = 100001;
pub const CRC: &str = "fictional-crc-key";
pub const API_KEY: &str = "fictional-api-key";
/// The stand-in operator's host: never resolved, every request to it is answered by the fake.
pub const MOCK: &str = "https://p24.mock.test";

pub fn configure() -> ApplicationBuilder {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(Przelewy24ServiceProvider);
        })
        .with_seeders(|seeders, _| {
            seeders.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_envs([
            ("APP_CURRENCY", "PLN"),
            ("P24_ENABLED", "true"),
            ("P24_MODE", "sandbox"),
            ("P24_MERCHANT_ID", "100001"),
            ("P24_POS_ID", "100001"),
            ("P24_CRC", CRC),
            ("P24_API_KEY", API_KEY),
            ("P24_BASE_URL", MOCK),
            ("P24_SESSION_PREFIX", "TEST"),
        ])
        .seed_once(zloty_store)
}

pub fn create() -> Application {
    configure().create()
}

/// The method switched off: installed and migrated, not offered.
pub fn create_disabled() -> Application {
    configure().with_envs([("P24_ENABLED", "false")]).create()
}

/// No credentials: the method must not be offered even when switched on.
pub fn create_without_credentials() -> Application {
    configure().with_envs([("P24_API_KEY", "")]).create()
}

/// The local simulator, outside production.
pub fn create_simulator() -> Application {
    configure()
        .with_envs([("P24_MODE", "simulator"), ("P24_API_KEY", ""), ("P24_CRC", "")])
        .create()
}

/// The host's own installer seeds the store; its one currency is then złoty.
#[seeder(without_events)]
pub async fn zloty_store() -> laravel::Result<()> {
    rusty_register::seeders::bagisto().await?;

    laravel::db::query!("UPDATE currencies SET code = 'PLN', name = 'Polish Zloty', symbol = 'zł' WHERE code = 'USD'")
        .statement()
        .await?;

    Ok(())
}

/// A visitor of the storefront whose requests share one session.
pub struct Shopper {
    app: Application,
    cookie: Mutex<Option<String>>,
}

impl Shopper {
    pub fn new(app: &Application) -> Self {
        Self {
            app: app.clone(),
            cookie: Mutex::new(None),
        }
    }

    pub async fn send(&self, request: TestRequest) -> TestResponse {
        let name = self.app.config().session.cookie.clone();
        let request = match self.cookie.lock().unwrap().clone() {
            Some(value) => request.cookie(&name, value),
            None => request,
        };

        let response = request.await;
        if let Some(value) = response.cookie(&name) {
            *self.cookie.lock().unwrap() = Some(value);
        }

        response
    }

    pub async fn get(&self, uri: impl AsRef<str>) -> TestResponse {
        self.send(self.app.get(uri.as_ref())).await
    }

    pub async fn post_json(&self, uri: impl AsRef<str>, data: Value) -> TestResponse {
        self.send(self.app.post(uri.as_ref()).json(data)).await
    }

    /// A cart of `qty` of the product, addressed and shipped, as the storefront's API builds it.
    pub async fn cart_ready_for_payment(&self, product: &Product, qty: i32) -> u32 {
        let cart = self
            .post_json(
                "/api/checkout/cart",
                json!({ "product_id": product.id, "quantity": qty }),
            )
            .await;
        cart.assert_ok();
        let cart_id = cart.json()["data"]["id"]
            .as_u64()
            .expect("the cart response names its cart") as u32;

        let address = json!({
            "first_name": "Jan",
            "last_name": "Testowy",
            "email": "jan.testowy@example.test",
            "address": ["ul. Przykładowa 1"],
            "city": "Testowo",
            "postcode": "00-000",
            "phone": "000000000",
            "country": "US",
            "state": "CA",
        });
        let mut billing = address.clone();
        billing["use_for_shipping"] = json!(true);

        self.post_json(
            "/api/checkout/onepage/addresses",
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();
        self.post_json(
            "/api/checkout/onepage/shipping-methods",
            json!({ "shipping_method": "free_free" }),
        )
        .await
        .assert_ok();

        cart_id
    }

    /// The cart ready and paying with Przelewy24, chosen through the storefront's checkout.
    pub async fn cart_paying_with_przelewy24(&self, product: &Product, qty: i32) -> u32 {
        let cart_id = self.cart_ready_for_payment(product, qty).await;

        self.post_json(
            "/api/checkout/onepage/payment-methods",
            json!({ "payment": { "method": "przelewy24" } }),
        )
        .await
        .assert_ok();

        cart_id
    }
}

/// An administrator of the store.
pub async fn admin() -> Admin {
    Admin::factory().create().await.expect("an administrator")
}

pub fn admin_session(admin: &Admin) -> Value {
    json!({ auth::admin::SESSION_KEY: admin.id })
}

/// A simple product at `price` zł with 100 in stock, created through the host's admin endpoints.
pub async fn simple_product(app: &Application, price: f64) -> Product {
    let admin = admin().await;
    let sku = format!("p24-{}", laravel::str::random(10).to_lowercase());

    app.post("/admin/catalog/products/create")
        .with_session(admin_session(&admin))
        .json(json!({ "type": "simple", "attribute_family_id": 1, "sku": sku }))
        .await
        .assert_ok();

    let product = Product::query()
        .filter(Product::sku.eq(sku.as_str()))
        .first_or_fail()
        .await
        .expect("the product is stored");

    save_product(app, &product, price, 100).await
}

/// The product saved again through the admin edit endpoint, at `price` with `stock` in stock.
pub async fn save_product(app: &Application, product: &Product, price: f64, stock: i64) -> Product {
    let admin = admin().await;

    app.put(format!("/admin/catalog/products/edit/{}", product.id))
        .with_session(admin_session(&admin))
        .json(json!({
            "sku": product.sku,
            "url_key": product.sku,
            "name": "Produkt testowy",
            "short_description": "Krótki opis.",
            "description": "Opis produktu testowego.",
            "price": price,
            "weight": 1,
            "product_number": product.sku,
            "channel": "default",
            "locale": "en",
            "status": 1,
            "visible_individually": 1,
            "guest_checkout": 1,
            "manage_stock": 1,
            "inventories": { "1": stock },
        }))
        .await
        .assert_redirect();

    Product::query().find_or_fail(product.id).await.expect("the product")
}

/// The payment placed from a cart.
pub async fn payment_of_cart(cart_id: u32) -> Payment {
    Payment::query()
        .filter(Payment::cart_id.eq(cart_id as i32))
        .first_or_fail()
        .await
        .expect("the cart's payment")
}

pub async fn order_of(payment: &Payment) -> Order {
    Order::find_or_fail(payment.order_id.expect("a placed payment"))
        .await
        .expect("the order")
}

/// A notification of the payment as the operator would sign it, for the operator's order `order_id`.
pub fn notification(payment: &Payment, order_id: i64) -> Notification {
    let mut notification = Notification {
        merchant_id: MERCHANT_ID,
        pos_id: POS_ID,
        session_id: payment.session().to_owned(),
        amount: payment.amount,
        origin_amount: payment.amount,
        currency: "PLN".to_owned(),
        order_id,
        method_id: 25,
        statement: "p24-TE-ST-00".to_owned(),
        sign: String::new(),
    };
    notification.sign = notification.expected_sign(CRC);
    notification
}

pub fn resign(mut notification: Notification) -> Notification {
    notification.sign = notification.expected_sign(CRC);
    notification
}

pub fn notification_body(notification: &Notification) -> Value {
    serde_json::to_value(notification).expect("the notification serializes")
}

/// The operator's answer to a registration.
pub fn registered(token: &str) -> Value {
    json!({ "data": { "token": token }, "responseCode": 0 })
}

pub fn verified() -> Value {
    json!({ "data": { "status": "success" }, "responseCode": 0 })
}

/// How many requests to the operator's endpoint the fake saw.
pub fn sent_to(http: &laravel::http::client::HttpFake, path: &str) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains(path))
        .count()
}

/// A cart placed and its payment registered, the customer sent to the payment page.
pub async fn placed_and_registered(app: &Application, shopper: &Shopper, price: f64) -> Payment {
    let product = simple_product(app, price).await;
    let cart_id = shopper.cart_paying_with_przelewy24(&product, 1).await;

    shopper.get("/przelewy24/redirect").await.assert_redirect();
    let payment = payment_of_cart(cart_id).await;
    shopper
        .get(format!("/przelewy24/pay/{}", payment.session()))
        .await
        .assert_redirect();

    Payment::query().find_or_fail(payment.id).await.expect("the payment")
}

pub async fn transactions_of(order: &Order) -> Vec<rusty_register::models::sales::OrderTransaction> {
    use rusty_register::models::sales::OrderTransaction;

    OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await
        .expect("the order's transactions")
}

pub async fn invoices_of(order: &Order) -> Vec<rusty_register::models::sales::Invoice> {
    use rusty_register::models::sales::Invoice;

    Invoice::query()
        .filter(Invoice::order_id.eq(order.id))
        .get()
        .await
        .expect("the order's invoices")
}

pub async fn fresh_order(order: &Order) -> Order {
    Order::find_or_fail(order.id).await.expect("the order")
}

pub async fn fresh_payment(payment: &Payment) -> Payment {
    Payment::query().find_or_fail(payment.id).await.expect("the payment")
}
