//! Refunds of Przelewy24 payments, built on the host's own refunds: when staff save a refund of
//! an order this package settled, its amount is held against the payment in the same transaction
//! and sent to the operator by a job under a request id fixed before the first try.
//!
//! A request that got no answer is never sent anew: it waits as `unknown` until the operator's
//! list of refunds says what became of it. Only a request the operator has no trace of long after
//! it was sent goes out again, under the same request id, which the operator refuses to take twice.

use laravel::db;
use laravel::errors::Status;
use laravel::event::{Event, listener};
use laravel::model::{create, update};
use laravel::prelude::ToSpan;
use laravel::queue::Queueable;
use laravel::time::{Dates, Timestamp};
use rusty_register::events::RefundSaved;
use rusty_register::models::sales::Order;

use crate::client::{Answer, Przelewy24Client, RefundAnswer};
use crate::config;
use crate::http::handlers::refund_notifications;
use crate::models::{Payment, RefundRequest};
use crate::money;
use crate::protocol::{CURRENCY, RefundItem, RefundNotification, RefundStatus};

/// Minutes after which a request the operator does not list is taken as never received.
const RESEND_AFTER_MINUTES: i64 = 30;

#[derive(Debug, thiserror::Error, Status)]
pub enum RefundRefused {
    #[error("Zwrot {requested} przekracza kwotę możliwą do zwrotu przez Przelewy24 ({available}).")]
    #[status(422)]
    ExceedsPayment { requested: String, available: String },
}

/// Holds a saved refund against the order's Przelewy24 payment, in the refund's transaction: a
/// refund larger than what is left of the payment rolls the whole refund back.
#[listener(at_dispatch)]
pub async fn hold_refund(event: Event<RefundSaved>) -> laravel::Result<()> {
    let refund = &event.refund;
    let Some(order_id) = refund.order_id else {
        return Ok(());
    };

    let Some(payment) = Payment::query()
        .filter(Payment::order_id.eq(order_id))
        .filter(Payment::status.eq(Payment::PAID))
        .lock_for_update()
        .first()
        .await?
    else {
        return Ok(());
    };

    let Some(amount) = refund.base_grand_total.as_ref().and_then(money::to_grosze) else {
        return Ok(());
    };

    if amount <= 0 {
        return Ok(());
    }

    let held = held(payment.id).await?;
    if held + amount > payment.amount {
        return Err(RefundRefused::ExceedsPayment {
            requested: money::format(amount),
            available: money::format(payment.amount - held),
        }
        .into());
    }

    let request = create!(RefundRequest {
        payment_id: payment.id,
        order_id: order_id,
        refund_id: Some(refund.id),
        amount: amount,
        request_id: laravel::str::uuid().to_string(),
        refunds_uuid: laravel::str::uuid().simple().to_string(),
    })
    .await?;

    tracing::info!(
        session = payment.session(),
        refund = refund.id,
        request = %request.request_id,
        amount,
        "przelewy24: refund held, to be sent"
    );

    SendRefund { id: request.id }.dispatch().await?;

    Ok(())
}

/// What the requests of a payment that still count hold of it, in grosze.
pub async fn held(payment_id: i64) -> laravel::Result<i64> {
    let requests = RefundRequest::query()
        .filter(RefundRequest::payment_id.eq(payment_id))
        .get()
        .await?;

    Ok(requests
        .iter()
        .filter(|request| request.holds_balance())
        .map(|request| request.amount)
        .sum())
}

/// Sends a held refund, or asks the operator what became of one already sent.
#[derive(Queueable)]
pub struct SendRefund {
    pub id: i64,
}

#[laravel::queue::job]
impl SendRefund {
    async fn handle(self) -> laravel::Result<()> {
        advance(self.id).await?;

        Ok(())
    }
}

/// What the next step of a request is, decided under its row lock.
enum Step {
    Send(RefundRequest),
    Reconcile(RefundRequest),
    Wait(RefundRequest),
}

/// Takes a request one step further: sends a queued one, reconciles one sent, and leaves a final
/// one alone. Running it again, or after a restart, never sends a request twice.
pub async fn advance(id: i64) -> laravel::Result<RefundRequest> {
    match claim(id).await? {
        Step::Send(request) => send(request).await,
        Step::Reconcile(request) => reconcile(request).await,
        Step::Wait(request) => Ok(request),
    }
}

async fn claim(id: i64) -> laravel::Result<Step> {
    db::transaction(async |_| {
        let mut request = lock(id).await?;

        match request.status.as_str() {
            RefundRequest::QUEUED => {
                let config = config::current();

                if config.is_simulator() || config.credentials().is_none() {
                    update!(request {
                        last_error: Some("Brak danych dostępowych Przelewy24: zwrot czeka.".to_owned())
                    })
                    .await?;

                    return Ok(Step::Wait(request));
                }

                update!(request {
                    status: RefundRequest::SENDING.to_owned(),
                    attempts: request.attempts + 1,
                    sent_at: Some(laravel::now()),
                })
                .await?;

                Ok(Step::Send(request))
            }
            // Interrupted between claiming and recording the answer: it may have reached the operator.
            RefundRequest::SENDING => {
                update!(request {
                    status: RefundRequest::UNKNOWN.to_owned(),
                    last_error: Some("Wysyłka przerwana przed odpowiedzią.".to_owned()),
                })
                .await?;

                Ok(Step::Reconcile(request))
            }
            RefundRequest::UNKNOWN | RefundRequest::ACCEPTED => Ok(Step::Reconcile(request)),
            _ => Ok(Step::Wait(request)),
        }
    })
    .await
}

async fn send(request: RefundRequest) -> laravel::Result<RefundRequest> {
    let config = config::current();
    let Some(client) = Przelewy24Client::from_config(&config) else {
        return record(
            request.id,
            RefundRequest::UNKNOWN,
            None,
            Some("Brak danych dostępowych."),
        )
        .await;
    };

    let payment = Payment::find_or_fail(request.payment_id).await?;
    let order = Order::find_or_fail(request.order_id).await?;

    let item = RefundItem {
        order_id: payment.p24_order_id.unwrap_or_default(),
        session_id: payment.session().to_owned(),
        amount: request.amount,
        description: format!("Zwrot {}", order.increment_id).chars().take(35).collect(),
    };
    let url_status = laravel::url::route(refund_notifications::store, ()).ok();

    let answer = client
        .refund(&request.request_id, &request.refunds_uuid, item, url_status)
        .await;

    tracing::info!(
        order = %order.increment_id,
        request = %request.request_id,
        amount = request.amount,
        answer = ?answer_kind(&answer),
        "przelewy24: refund sent"
    );

    match answer {
        RefundAnswer::Accepted(message) => record(request.id, RefundRequest::ACCEPTED, Some(&message), None).await,
        RefundAnswer::Rejected(message) => record(request.id, RefundRequest::REJECTED, Some(&message), None).await,
        RefundAnswer::Failed(message) => record(request.id, RefundRequest::FAILED, None, Some(&message)).await,
        RefundAnswer::Unknown(message) => record(request.id, RefundRequest::UNKNOWN, None, Some(&message)).await,
    }
}

/// Reads the request's fate from the operator's list of the transaction's refunds.
async fn reconcile(request: RefundRequest) -> laravel::Result<RefundRequest> {
    let config = config::current();
    let Some(client) = Przelewy24Client::from_config(&config) else {
        return Ok(request);
    };

    let payment = Payment::find_or_fail(request.payment_id).await?;
    let refunds = match client.refunds(payment.p24_order_id.unwrap_or_default()).await {
        Answer::Done(refunds) => refunds,
        Answer::Refused { message, .. } | Answer::Unknown(message) => {
            return record(request.id, &request.status, None, Some(&message)).await;
        }
    };

    match refunds.iter().find(|refund| refund.request_id == request.request_id) {
        Some(listed) => match listed.status {
            RefundStatus::Completed => record(request.id, RefundRequest::COMPLETED, None, None).await,
            RefundStatus::Pending | RefundStatus::AwaitingApproval => {
                record(request.id, RefundRequest::ACCEPTED, None, None).await
            }
            RefundStatus::Rejected => {
                record(
                    request.id,
                    RefundRequest::REJECTED,
                    Some("Odrzucony przez operatora."),
                    None,
                )
                .await
            }
            RefundStatus::Unknown(_) => Ok(request),
        },
        None if request.status == RefundRequest::UNKNOWN && sent_long_ago(request.sent_at) => {
            record(
                request.id,
                RefundRequest::QUEUED,
                None,
                Some("Operator nie zna zlecenia: zostanie wysłane ponownie z tym samym requestId."),
            )
            .await
        }
        None => Ok(request),
    }
}

/// A refund status notification: final word on a request the operator took.
pub async fn notify(notification: &RefundNotification) -> laravel::Result<u16> {
    let config = config::current();
    let Some(credentials) = config.credentials() else {
        return Ok(503);
    };

    if !notification.is_signed_with(&credentials.crc) || notification.merchant_id != credentials.merchant_id {
        return Ok(400);
    }

    let Some(request) = RefundRequest::query()
        .filter(RefundRequest::request_id.eq(notification.request_id.as_str()))
        .filter(RefundRequest::refunds_uuid.eq(notification.refunds_uuid.as_str()))
        .first()
        .await?
    else {
        return Ok(404);
    };

    if notification.amount != request.amount || notification.currency != CURRENCY {
        return Ok(400);
    }

    let status = if notification.is_completed() {
        RefundRequest::COMPLETED
    } else {
        RefundRequest::REJECTED
    };
    let message = (!notification.is_completed()).then_some("Odrzucony przez operatora (powiadomienie).");

    let request = record(request.id, status, message, None).await?;
    tracing::info!(request = %request.request_id, status = %request.status, "przelewy24: refund notification");

    Ok(200)
}

/// Every request still waiting for a step: the reconciliation the scheduler runs.
pub async fn advance_open() -> laravel::Result<Vec<RefundRequest>> {
    let open = RefundRequest::query()
        .filter(RefundRequest::status.is_in([
            RefundRequest::QUEUED,
            RefundRequest::SENDING,
            RefundRequest::UNKNOWN,
            RefundRequest::ACCEPTED,
        ]))
        .get()
        .await?;

    let mut advanced = Vec::with_capacity(open.len());
    for request in open {
        advanced.push(advance(request.id).await?);
    }

    Ok(advanced)
}

/// Records an outcome under the row lock. A final outcome is never overwritten, so a late or
/// repeated answer cannot undo a completed or rejected refund.
async fn record(id: i64, status: &str, message: Option<&str>, error: Option<&str>) -> laravel::Result<RefundRequest> {
    let status = status.to_owned();
    let message = message.map(str::to_owned);
    let error = error.map(str::to_owned);

    db::transaction(async |_| {
        let mut request = lock(id).await?;

        if request.is_final() {
            return Ok(request);
        }

        let now = laravel::now().timestamp();
        let accepted_at = match status.as_str() {
            RefundRequest::ACCEPTED | RefundRequest::COMPLETED => request.accepted_at.or(Some(now)),
            _ => request.accepted_at,
        };
        let completed_at = (status == RefundRequest::COMPLETED).then_some(now);

        update!(request {
            status: status.clone(),
            operator_message: message.clone().or(request.operator_message.clone()),
            last_error: error.clone(),
            accepted_at: accepted_at,
            completed_at: completed_at,
        })
        .await?;

        Ok(request)
    })
    .await
}

async fn lock(id: i64) -> laravel::Result<RefundRequest> {
    RefundRequest::query()
        .filter(RefundRequest::id.eq(id))
        .lock_for_update()
        .first_or_fail()
        .await
}

fn sent_long_ago(sent_at: Option<Timestamp>) -> bool {
    sent_at.is_none_or(|sent_at| sent_at.plus(RESEND_AFTER_MINUTES.minutes()).is_past())
}

fn answer_kind(answer: &RefundAnswer) -> &'static str {
    match answer {
        RefundAnswer::Accepted(_) => "accepted",
        RefundAnswer::Rejected(_) => "rejected",
        RefundAnswer::Failed(_) => "failed",
        RefundAnswer::Unknown(_) => "unknown",
    }
}
