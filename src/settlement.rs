//! A status notification turned into money on the order: checked against the stored payment,
//! confirmed with `transaction/verify`, and settled once under the order and payment locks.

use laravel::db;
use laravel::model::{create, update};
use rusty_register::http::handlers::gateways::{add_comment, payment_method, prepare_invoice_data};
use rusty_register::models::sales::{Invoice, Order, OrderTransaction};
use rusty_register::sales::invoices;
use serde_json::json;

use crate::client::{Answer, Przelewy24Client};
use crate::config;
use crate::method::CODE;
use crate::models::{Notification as Received, Payment, Settlement};
use crate::money;
use crate::payments;
use crate::protocol::{CURRENCY, Notification};

/// What a notification came to. Only `Settled` and `Reconcile` have a financial effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Verified and recorded on the order: its invoice, its transaction.
    Settled,
    /// Verified for an order canceled before the money came: kept as an inflow to reconcile.
    Reconcile,
    /// The payment was settled from this operator order already.
    Duplicate,
    /// No credentials to check or verify with.
    Unavailable,
    BadSignature,
    /// Another merchant or point of sale.
    WrongAccount,
    UnknownSession,
    WrongCurrency,
    WrongAmount,
    /// The payment was settled from another operator order.
    Conflict,
    /// The operator did not confirm the transaction.
    VerifyRefused,
    /// No answer from `transaction/verify`: the operator notifies again.
    VerifyUnknown,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Reconcile => "reconcile",
            Self::Duplicate => "duplicate",
            Self::Unavailable => "unavailable",
            Self::BadSignature => "bad_signature",
            Self::WrongAccount => "wrong_account",
            Self::UnknownSession => "unknown_session",
            Self::WrongCurrency => "wrong_currency",
            Self::WrongAmount => "wrong_amount",
            Self::Conflict => "conflict",
            Self::VerifyRefused => "verify_refused",
            Self::VerifyUnknown => "verify_unknown",
        }
    }

    /// The status the notification is answered with: anything but 2xx makes the operator retry.
    pub fn http_status(self) -> u16 {
        match self {
            Self::Settled | Self::Reconcile | Self::Duplicate => 200,
            Self::Unavailable => 503,
            Self::UnknownSession => 404,
            Self::Conflict => 409,
            Self::VerifyUnknown => 502,
            Self::BadSignature | Self::WrongAccount | Self::WrongCurrency | Self::WrongAmount | Self::VerifyRefused => {
                400
            }
        }
    }
}

/// Handles one notification and keeps a record of it whatever it came to.
pub async fn receive(notification: &Notification) -> laravel::Result<Outcome> {
    let (outcome, payment_id) = judge(notification).await?;

    create!(Received {
        payment_id: payment_id,
        session_id: notification.session_id.chars().take(100).collect::<String>(),
        p24_order_id: notification.order_id,
        merchant_id: notification.merchant_id,
        pos_id: notification.pos_id,
        amount: notification.amount,
        origin_amount: notification.origin_amount,
        currency: notification.currency.chars().take(3).collect::<String>(),
        method_id: notification.method_id,
        outcome: outcome.as_str(),
    })
    .await?;

    let log = format!("przelewy24: notification {}", outcome.as_str());
    if matches!(outcome, Outcome::Settled | Outcome::Reconcile | Outcome::Duplicate) {
        tracing::info!(session = %notification.session_id, p24_order = notification.order_id, "{log}");
    } else {
        tracing::warn!(session = %notification.session_id, p24_order = notification.order_id, "{log}");
    }

    Ok(outcome)
}

async fn judge(notification: &Notification) -> laravel::Result<(Outcome, Option<i64>)> {
    let config = config::current();
    let Some(client) = Przelewy24Client::from_config(&config) else {
        return Ok((Outcome::Unavailable, None));
    };
    let credentials = client.credentials();

    if !notification.is_signed_with(&credentials.crc) {
        return Ok((Outcome::BadSignature, None));
    }

    if notification.merchant_id != credentials.merchant_id || notification.pos_id != credentials.pos_id {
        return Ok((Outcome::WrongAccount, None));
    }

    let Some((payment, _)) = payments::for_session(&notification.session_id).await? else {
        return Ok((Outcome::UnknownSession, None));
    };
    let judged = |outcome| Ok((outcome, Some(payment.id)));

    if notification.currency != CURRENCY || payment.currency != CURRENCY {
        return judged(Outcome::WrongCurrency);
    }

    if notification.amount != payment.amount || notification.origin_amount != payment.amount {
        return judged(Outcome::WrongAmount);
    }

    if let Some(outcome) = settled_already(&payment, notification) {
        return judged(outcome);
    }

    match client
        .verify(&notification.session_id, notification.order_id, payment.amount)
        .await
    {
        Answer::Done(()) => {}
        Answer::Refused { .. } => return judged(Outcome::VerifyRefused),
        Answer::Unknown(_) => return judged(Outcome::VerifyUnknown),
    }

    let outcome = db::transaction(async |_| settle(notification).await).await?;

    judged(outcome)
}

/// What a notification for a payment no longer pending is: the same operator order again, or
/// another one paying the same session.
fn settled_already(payment: &Payment, notification: &Notification) -> Option<Outcome> {
    if payment.is_pending() {
        return None;
    }

    Some(if payment.p24_order_id == Some(notification.order_id) {
        Outcome::Duplicate
    } else {
        Outcome::Conflict
    })
}

/// The financial effect of a verified payment, under the order and payment locks.
async fn settle(notification: &Notification) -> laravel::Result<Outcome> {
    let Some((mut payment, order)) = payments::lock(&notification.session_id).await? else {
        return Ok(Outcome::UnknownSession);
    };

    if let Some(outcome) = settled_already(&payment, notification) {
        return Ok(outcome);
    }

    let paid_at = laravel::now();

    if order.status.as_deref() == Some(Order::STATUS_CANCELED) {
        update!(payment {
            status: Payment::RECONCILE.to_owned(),
            p24_order_id: Some(notification.order_id),
            paid_at: Some(paid_at),
        })
        .await?;

        create!(Settlement {
            payment_id: payment.id,
            order_id: order.id,
            p24_order_id: notification.order_id,
            amount: payment.amount,
            kind: "reconcile",
            invoice_id: None::<u32>,
            order_transaction_id: None::<u32>,
        })
        .await?;

        add_comment(
            &order,
            &format!(
                "Przelewy24: wpłata {} (zamówienie operatora {}) po anulowaniu zamówienia. Do rozliczenia ręcznie.",
                money::format(payment.amount),
                notification.order_id
            ),
        )
        .await?;

        return Ok(Outcome::Reconcile);
    }

    let invoice = invoice_for_payment(&order).await?;
    let method = payment_method(&order).await?.unwrap_or_else(|| CODE.to_owned());

    let transaction = create!(OrderTransaction {
        transaction_id: notification.order_id.to_string(),
        status: Some("paid".to_owned()),
        r#type: Some(CODE.to_owned()),
        payment_method: Some(method),
        order_id: order.id,
        invoice_id: invoice.id,
        amount: Some(money::from_grosze(payment.amount)),
        data: Some(json!({
            "session_id": notification.session_id,
            "p24_order_id": notification.order_id,
            "method_id": notification.method_id,
        })),
    })
    .await?;

    let mut order = Order::find_or_fail(order.id).await?;
    if payments::is_awaiting_payment(&order) {
        update!(order {
            status: Some(Order::STATUS_PROCESSING.to_owned())
        })
        .await?;
    }

    update!(payment {
        status: Payment::PAID.to_owned(),
        p24_order_id: Some(notification.order_id),
        paid_at: Some(paid_at),
    })
    .await?;

    create!(Settlement {
        payment_id: payment.id,
        order_id: order.id,
        p24_order_id: notification.order_id,
        amount: payment.amount,
        kind: "settled",
        invoice_id: Some(invoice.id),
        order_transaction_id: Some(transaction.id),
    })
    .await?;

    add_comment(
        &order,
        &format!(
            "Przelewy24: opłacono {} (zamówienie operatora {}).",
            money::format(payment.amount),
            notification.order_id
        ),
    )
    .await?;

    Ok(Outcome::Settled)
}

/// A new invoice for what is left to invoice, otherwise the latest one staff created.
async fn invoice_for_payment(order: &Order) -> laravel::Result<Invoice> {
    if order.can_invoice().await? {
        return invoices::create(prepare_invoice_data(order).await?, None, None).await;
    }

    match Invoice::query()
        .filter(Invoice::order_id.eq(order.id))
        .order_by(Invoice::id.desc())
        .first()
        .await?
    {
        Some(invoice) => Ok(invoice),
        None => invoices::create(prepare_invoice_data(order).await?, None, None).await,
    }
}
