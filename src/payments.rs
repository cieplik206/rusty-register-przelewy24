//! Opening a placed order's payment: registering it with Przelewy24 at most once while it is
//! being paid, and where the customer lands when nothing is left to pay.

use laravel::db;
use laravel::model::{create, update};
use rusty_register::models::sales::Order;

use crate::client::{Answer, Przelewy24Client, Registration as Request};
use crate::config;
use crate::http::handlers::{notifications, returns, simulator};
use crate::models::{Payment, Registration};
use crate::protocol::TransactionStatus;

/// Where the pay route sends the customer.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// The payment page, or the simulator.
    PaymentPage(String),
    /// Nothing to send them to now: the landing page says why.
    Landing,
}

/// The payment of a session, or `None` for a session the store never opened.
pub async fn for_session(session_id: &str) -> laravel::Result<Option<(Payment, Order)>> {
    let Some(payment) = Payment::query()
        .filter(Payment::session_id.eq(session_id))
        .first()
        .await?
    else {
        return Ok(None);
    };

    let Some(order_id) = payment.order_id else {
        return Ok(None);
    };

    Ok(Order::find(order_id).await?.map(|order| (payment, order)))
}

/// The payment page of an order still waiting for its money: the stored one, or a registration
/// made under the order and payment row locks, so concurrent clicks register once.
pub async fn open(session_id: &str) -> laravel::Result<Next> {
    db::transaction(async |_| open_locked(session_id).await).await
}

async fn open_locked(session_id: &str) -> laravel::Result<Next> {
    let Some((payment, order)) = lock(session_id).await? else {
        return Ok(Next::Landing);
    };

    if !payment.is_pending() || !is_awaiting_payment(&order) {
        return Ok(Next::Landing);
    }

    if let Some(url) = payment.redirect_url.clone() {
        return Ok(Next::PaymentPage(url));
    }

    let config = config::current();

    if config.is_simulator() {
        let url = laravel::url::signed_route(simulator::show, session_id)?;
        record(&payment, "simulated", None, None).await?;
        return Ok(Next::PaymentPage(url));
    }

    let Some(client) = Przelewy24Client::from_config(&config) else {
        record(&payment, "refused", None, Some("Brak danych dostępowych Przelewy24.")).await?;
        return Ok(Next::Landing);
    };

    if had_unknown_registration(&payment).await? {
        match client.transaction(session_id).await {
            Answer::Done(Some(transaction)) if transaction.status != TransactionStatus::NoPayment => {
                record(
                    &payment,
                    "already_paid",
                    None,
                    Some("Operator ma już wpłatę tej sesji."),
                )
                .await?;
                return Ok(Next::Landing);
            }
            Answer::Done(_) => {}
            Answer::Refused { status, message } => {
                record(&payment, "unknown", Some(status), Some(&message)).await?;
                return Ok(Next::Landing);
            }
            Answer::Unknown(message) => {
                record(&payment, "unknown", None, Some(&message)).await?;
                return Ok(Next::Landing);
            }
        }
    }

    let answer = client
        .register(Request {
            session_id,
            amount: payment.amount,
            description: format!("Zamówienie {}", order.increment_id),
            email: order.customer_email.clone().unwrap_or_default(),
            client: customer_name(&order),
            url_return: laravel::url::route(returns::show, session_id)?,
            url_status: laravel::url::route(notifications::store, ())?,
        })
        .await;

    match answer {
        Answer::Done(token) => {
            let url = client.payment_page(&token);
            let mut payment = payment;

            update!(payment {
                redirect_url: Some(url.clone()),
                registered_at: Some(laravel::now()),
            })
            .await?;

            record(&payment, "registered", Some(200), None).await?;
            tracing::info!(order = %order.increment_id, session = session_id, "przelewy24: payment registered");

            Ok(Next::PaymentPage(url))
        }
        Answer::Refused { status, message } => {
            record(&payment, "refused", Some(status), Some(&message)).await?;
            tracing::warn!(order = %order.increment_id, session = session_id, status, "przelewy24: registration refused");

            Ok(Next::Landing)
        }
        Answer::Unknown(message) => {
            record(&payment, "unknown", None, Some(&message)).await?;
            tracing::warn!(order = %order.increment_id, session = session_id, "przelewy24: registration unanswered");

            Ok(Next::Landing)
        }
    }
}

/// The order and payment rows of a session, locked in that order: the order the settlement and
/// the refunds lock it in.
pub async fn lock(session_id: &str) -> laravel::Result<Option<(Payment, Order)>> {
    let Some((payment, _)) = for_session(session_id).await? else {
        return Ok(None);
    };

    let order_id = payment.order_id.unwrap_or_default();
    let order = Order::query()
        .filter(Order::id.eq(order_id))
        .lock_for_update()
        .first_or_fail()
        .await?;
    let payment = Payment::query()
        .filter(Payment::id.eq(payment.id))
        .lock_for_update()
        .first_or_fail()
        .await?;

    Ok(Some((payment, order)))
}

/// Whether the order still waits for its money.
pub fn is_awaiting_payment(order: &Order) -> bool {
    matches!(
        order.status.as_deref(),
        Some(Order::STATUS_PENDING | Order::STATUS_PENDING_PAYMENT)
    )
}

/// The simulator's "paid" button: marks the attempt as simulated, which settles nothing.
pub async fn simulate(session_id: &str) -> laravel::Result<()> {
    db::transaction(async |_| {
        let Some((mut payment, _)) = lock(session_id).await? else {
            return Ok(());
        };

        update!(payment {
            simulated_at: Some(laravel::now())
        })
        .await?;

        Ok(())
    })
    .await
}

/// Where a customer coming back lands.
#[derive(Debug, PartialEq, Eq)]
pub enum Landing {
    Paid,
    Canceled,
    Pending { simulated: bool },
}

pub fn landing(payment: &Payment, order: &Order) -> Landing {
    if order.status.as_deref() == Some(Order::STATUS_CANCELED) {
        return Landing::Canceled;
    }

    if payment.status == Payment::PAID {
        return Landing::Paid;
    }

    Landing::Pending {
        simulated: payment.simulated_at.is_some(),
    }
}

async fn had_unknown_registration(payment: &Payment) -> laravel::Result<bool> {
    Registration::query()
        .filter(Registration::payment_id.eq(payment.id))
        .filter(Registration::outcome.eq("unknown"))
        .exists()
        .await
}

async fn record(payment: &Payment, outcome: &str, status: Option<u16>, message: Option<&str>) -> laravel::Result<()> {
    create!(Registration {
        payment_id: payment.id,
        outcome: outcome,
        http_status: status.map(i32::from),
        message: message.map(|message| message.chars().take(500).collect::<String>()),
    })
    .await?;

    Ok(())
}

fn customer_name(order: &Order) -> Option<String> {
    let name = format!(
        "{} {}",
        order.customer_first_name.as_deref().unwrap_or_default(),
        order.customer_last_name.as_deref().unwrap_or_default()
    );
    let name = name.trim();

    (!name.is_empty()).then(|| name.chars().take(40).collect())
}
