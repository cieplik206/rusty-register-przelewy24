//! The package's records: a payment per placed order, the attempts to register it, the
//! notifications received, the one settlement a payment can have, and its refunds.

use laravel::model::model;
use laravel::time::Timestamp;

/// The Przelewy24 payment of an order placed from a cart: its stable session id, the amount
/// registered in grosze and whether the money arrived.
#[model(table = "p24_payments")]
pub struct Payment {
    pub id: i64,
    pub cart_id: i32,
    pub order_id: Option<u32>,
    pub session_id: Option<String>,
    #[default]
    pub amount: i64,
    #[default]
    pub currency: String,
    #[default]
    pub status: String,
    pub redirect_url: Option<String>,
    pub registered_at: Option<Timestamp>,
    pub simulated_at: Option<Timestamp>,
    pub p24_order_id: Option<i64>,
    pub paid_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Payment {
    /// Waiting for the money.
    pub const PENDING: &str = "pending";
    /// Paid, verified and settled on the order.
    pub const PAID: &str = "paid";
    /// Paid and verified for an order that was canceled first: money to reconcile by hand.
    pub const RECONCILE: &str = "reconcile";

    pub fn is_pending(&self) -> bool {
        self.status == Self::PENDING
    }

    /// The session id, which every placed payment has.
    pub fn session(&self) -> &str {
        self.session_id.as_deref().unwrap_or_default()
    }
}

/// One attempt to register a payment with the operator, kept for support and logs.
#[model(table = "p24_registrations")]
pub struct Registration {
    pub id: i64,
    pub payment_id: i64,
    pub outcome: String,
    pub http_status: Option<i32>,
    pub message: Option<String>,
    pub created_at: Option<Timestamp>,
}

/// A status notification as received, with what the store made of it.
#[model(table = "p24_notifications")]
pub struct Notification {
    pub id: i64,
    pub payment_id: Option<i64>,
    pub session_id: String,
    pub p24_order_id: i64,
    pub merchant_id: i64,
    pub pos_id: i64,
    pub amount: i64,
    pub origin_amount: i64,
    pub currency: String,
    pub method_id: i64,
    pub outcome: String,
    pub created_at: Option<Timestamp>,
}

/// The financial effect of a verified payment, at most one per payment and per operator order.
#[model(table = "p24_settlements")]
pub struct Settlement {
    pub id: i64,
    pub payment_id: i64,
    pub order_id: u32,
    pub p24_order_id: i64,
    pub amount: i64,
    pub kind: String,
    pub invoice_id: Option<u32>,
    pub order_transaction_id: Option<u32>,
    pub created_at: Option<Timestamp>,
}

/// A refund sent, or to be sent, to the operator under its own durable request id.
#[model(table = "p24_refunds")]
pub struct RefundRequest {
    pub id: i64,
    pub payment_id: i64,
    pub order_id: u32,
    pub refund_id: Option<u32>,
    pub amount: i64,
    pub request_id: String,
    pub refunds_uuid: String,
    #[default]
    pub status: String,
    #[default]
    pub attempts: i32,
    pub operator_message: Option<String>,
    pub last_error: Option<String>,
    pub sent_at: Option<Timestamp>,
    pub accepted_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl RefundRequest {
    /// Saved, not yet sent.
    pub const QUEUED: &str = "queued";
    /// Being sent; a request found in this state was interrupted and its outcome is unknown.
    pub const SENDING: &str = "sending";
    /// Sent without an answer (timeout, lost connection, server error): never resent blindly.
    pub const UNKNOWN: &str = "unknown";
    /// The operator took the order to refund, which is not yet the money returned.
    pub const ACCEPTED: &str = "accepted";
    /// The operator confirmed the money was returned.
    pub const COMPLETED: &str = "completed";
    /// The operator refused or rejected the refund.
    pub const REJECTED: &str = "rejected";
    /// The request never reached the operator's books (credentials, invalid input).
    pub const FAILED: &str = "failed";

    /// Whether the amount still counts against what may be refunded.
    pub fn holds_balance(&self) -> bool {
        !matches!(self.status.as_str(), Self::REJECTED | Self::FAILED)
    }

    /// Whether the outcome is final.
    pub fn is_final(&self) -> bool {
        matches!(self.status.as_str(), Self::COMPLETED | Self::REJECTED)
    }
}
