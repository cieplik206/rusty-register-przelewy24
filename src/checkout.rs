//! Placing a cart's one order for Przelewy24. The cart's payment row is claimed first and locked,
//! so a double click, a second tab or a refreshed redirect ends on the same order and session.

use laravel::db;
use laravel::model::update;
use rusty_register::cart_rule::CouponUsageLimitExceeded;
use rusty_register::http::handlers::gateways::collect_cart;
use rusty_register::models::checkout::Cart as CartModel;
use rusty_register::models::product::Product;
use rusty_register::models::sales::Order;
use rusty_register::product::type_instance::type_instance;
use rusty_register::sales::exceptions::InsufficientInventory;
use rusty_register::sales::{order_creation, transformers};

use crate::config;
use crate::models::Payment;
use crate::money;
use crate::protocol::CURRENCY;

/// What placing a cart came to.
#[derive(Debug)]
pub enum Placement {
    /// The order placed now, waiting for its payment.
    Placed(Payment),
    /// The order an earlier request placed from this cart.
    Existing(Payment),
    /// The cart is gone or already done with.
    Gone,
    /// The cart cannot become an order, with the reason to show the customer.
    Refused(String),
    /// The cart's coupon has been used up meanwhile; the cart has to drop it first.
    CouponUsedUp(String),
}

/// Places the cart's order once and gives it its Przelewy24 session, in one transaction.
pub async fn place(cart_id: u32) -> laravel::Result<Placement> {
    let result = db::transaction(async |_| place_locked(cart_id).await).await;

    match result {
        Err(error) if error.downcast_ref::<CouponUsageLimitExceeded>().is_some() => {
            Ok(Placement::CouponUsedUp(error.to_string()))
        }
        Err(error) if error.downcast_ref::<InsufficientInventory>().is_some() => {
            Ok(Placement::Refused(error.to_string()))
        }
        other => other,
    }
}

/// The payment placed from the cart, read without locks.
pub async fn existing(cart_id: u32) -> laravel::Result<Option<Payment>> {
    Payment::query()
        .filter(Payment::cart_id.eq(cart_id as i32))
        .filter(Payment::order_id.is_not_null())
        .first()
        .await
}

async fn place_locked(cart_id: u32) -> laravel::Result<Placement> {
    let cart_key = cart_id as i32;

    db::query!(
        "INSERT INTO p24_payments (cart_id, created_at, updated_at) VALUES ({cart_key}, now(), now())
         ON CONFLICT (cart_id) DO NOTHING"
    )
    .insert()
    .await?;

    let mut payment = Payment::query()
        .filter(Payment::cart_id.eq(cart_key))
        .lock_for_update()
        .first_or_fail()
        .await?;

    if payment.order_id.is_some() {
        return Ok(Placement::Existing(payment));
    }

    let usable = db::query!("SELECT id FROM cart WHERE id = {cart_key} AND (is_active OR is_buy_now) FOR UPDATE")
        .select_one()
        .await?
        .is_some();

    let Some((facade, model)) = (if usable { collect_cart(cart_id).await? } else { None }) else {
        return Ok(Placement::Gone);
    };

    let currencies = [&model.base_currency_code, &model.cart_currency_code];
    if currencies.iter().any(|code| code.as_deref() != Some(CURRENCY)) {
        return Ok(Placement::Refused(
            "Przelewy24 przyjmuje wyłącznie płatności w złotych (PLN).".to_owned(),
        ));
    }

    let errors = facade.get_errors().await?;
    if !errors.is_empty() {
        return Ok(Placement::Refused(refusal(&model, &errors).await?));
    }

    let data = transformers::order_resource(&model).await?;
    let order = order_creation::create(&data).await?;
    attach(&mut payment, order).await?;
    facade.deactivate_cart().await?;

    Ok(Placement::Placed(payment))
}

/// The payment of an order the host's checkout placed, claimed once: the same payment and
/// session for every call with that order. It runs inside the host's placing transaction, so an
/// error drops the order too.
pub async fn for_order(order: &Order) -> laravel::Result<Payment> {
    let cart_key = order
        .cart_id
        .ok_or_else(|| laravel::Error::msg("the order was placed without a cart"))?;

    db::query!(
        "INSERT INTO p24_payments (cart_id, created_at, updated_at) VALUES ({cart_key}, now(), now())
         ON CONFLICT (cart_id) DO NOTHING"
    )
    .insert()
    .await?;

    let mut payment = Payment::query()
        .filter(Payment::cart_id.eq(cart_key))
        .lock_for_update()
        .first_or_fail()
        .await?;

    match payment.order_id {
        Some(order_id) if order_id == order.id => Ok(payment),
        Some(_) => Err(laravel::Error::msg(
            "the cart's Przelewy24 payment belongs to another order",
        )),
        None if order.order_currency_code.as_deref() != Some(CURRENCY) => {
            Err(laravel::Error::msg("Przelewy24 takes orders in PLN only"))
        }
        None => {
            attach(&mut payment, order.clone()).await?;
            Ok(payment)
        }
    }
}

/// Gives the claimed payment its order and session, and sets the order waiting for payment.
async fn attach(payment: &mut Payment, mut order: Order) -> laravel::Result<()> {
    update!(order {
        status: Some(Order::STATUS_PENDING_PAYMENT.to_owned())
    })
    .await?;

    let amount = order
        .base_grand_total
        .as_ref()
        .and_then(money::to_grosze)
        .ok_or_else(|| laravel::Error::msg("the order total does not convert to grosze"))?;

    let session_id = session_id_for(&order);

    update!(payment {
        order_id: Some(order.id),
        session_id: Some(session_id.clone()),
        amount: amount,
        currency: CURRENCY.to_owned(),
    })
    .await?;

    tracing::info!(
        order = %order.increment_id,
        session = %session_id,
        amount,
        cart = payment.cart_id,
        "przelewy24: order placed, waiting for payment"
    );

    Ok(())
}

/// Why the cart cannot become an order, naming the products short of stock.
async fn refusal(model: &CartModel, errors: &serde_json::Map<String, serde_json::Value>) -> laravel::Result<String> {
    let message = errors
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Koszyk wymaga poprawek przed złożeniem zamówienia.")
        .to_owned();

    if errors.get("error_code").and_then(serde_json::Value::as_str) != Some("INSUFFICIENT_QUANTITY") {
        return Ok(message);
    }

    let mut short = Vec::new();
    for item in model.items().get().await? {
        let Some(product) = Product::find(item.product_id).await? else {
            continue;
        };
        let quantity = i32::try_from(item.quantity).unwrap_or(i32::MAX);

        if !type_instance(&product).have_sufficient_quantity(quantity).await? {
            short.push(item.name.unwrap_or_else(|| product.sku.clone()));
        }
    }

    Ok(if short.is_empty() {
        message
    } else {
        format!("Niewystarczająca ilość w magazynie: {}.", short.join(", "))
    })
}

/// `{prefix}-{order number}-{random}`: unique, stable for the order and at most 100 characters.
fn session_id_for(order: &Order) -> String {
    let prefix: String = config::current()
        .session_prefix
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .take(20)
        .collect();

    format!(
        "{prefix}-{}-{}",
        order.increment_id.chars().take(40).collect::<String>(),
        laravel::str::random(12).to_lowercase()
    )
}
