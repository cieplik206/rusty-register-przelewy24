//! The Przelewy24 REST contract this package speaks (documentation version 1.0.18): the bodies it
//! sends and receives and the `sign` checksum of each. Every message signs its own set of fields
//! in its own order, so each has a struct whose field order is the documented one.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha384};

/// The only currency the store settles through Przelewy24.
pub const CURRENCY: &str = "PLN";

/// `{"sessionId","merchantId","amount","currency","crc"}`: the checksum of `transaction/register`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterSign<'a> {
    pub session_id: &'a str,
    pub merchant_id: i64,
    pub amount: i64,
    pub currency: &'a str,
    pub crc: &'a str,
}

/// `{"merchantId","posId","sessionId","amount","originAmount","currency","orderId","methodId",
/// "statement","crc"}`: the checksum of a transaction status notification.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSign<'a> {
    pub merchant_id: i64,
    pub pos_id: i64,
    pub session_id: &'a str,
    pub amount: i64,
    pub origin_amount: i64,
    pub currency: &'a str,
    pub order_id: i64,
    pub method_id: i64,
    pub statement: &'a str,
    pub crc: &'a str,
}

/// `{"sessionId","orderId","amount","currency","crc"}`: the checksum of `transaction/verify`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifySign<'a> {
    pub session_id: &'a str,
    pub order_id: i64,
    pub amount: i64,
    pub currency: &'a str,
    pub crc: &'a str,
}

/// `{"orderId","sessionId","refundsUuid","merchantId","amount","currency","status","crc"}`: the
/// checksum of a refund status notification.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundNotificationSign<'a> {
    pub order_id: i64,
    pub session_id: &'a str,
    pub refunds_uuid: &'a str,
    pub merchant_id: i64,
    pub amount: i64,
    pub currency: &'a str,
    pub status: i64,
    pub crc: &'a str,
}

/// SHA-384 of the fields as PHP's `json_encode($fields, JSON_UNESCAPED_UNICODE |
/// JSON_UNESCAPED_SLASHES)` writes them, in lowercase hex.
pub fn sign(fields: &impl Serialize) -> String {
    let json = serde_json::to_string(fields).expect("the signed fields serialize");

    hex::encode(Sha384::digest(php_json(&json).as_bytes()))
}

/// Compares a received checksum with the expected one in time independent of where they differ.
pub fn signatures_match(expected: &str, received: &str) -> bool {
    expected.len() == received.len()
        && expected
            .bytes()
            .zip(received.bytes())
            .fold(0u8, |difference, (left, right)| difference | (left ^ right))
            == 0
}

/// PHP still escapes U+2028 and U+2029 under `JSON_UNESCAPED_UNICODE`, which serde_json leaves as
/// they are...
fn php_json(json: &str) -> String {
    json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// `POST /api/v1/transaction/register`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
    pub merchant_id: i64,
    pub pos_id: i64,
    pub session_id: String,
    pub amount: i64,
    pub currency: String,
    pub description: String,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    pub country: String,
    pub language: String,
    pub url_return: String,
    pub url_status: String,
    pub time_limit: i64,
    pub sign: String,
}

/// The transaction status notification Przelewy24 posts to `urlStatus`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Notification {
    pub merchant_id: i64,
    pub pos_id: i64,
    pub session_id: String,
    pub amount: i64,
    pub origin_amount: i64,
    pub currency: String,
    pub order_id: i64,
    pub method_id: i64,
    pub statement: String,
    pub sign: String,
}

impl Notification {
    /// The checksum the notification should carry under the CRC key.
    pub fn expected_sign(&self, crc: &str) -> String {
        sign(&NotificationSign {
            merchant_id: self.merchant_id,
            pos_id: self.pos_id,
            session_id: &self.session_id,
            amount: self.amount,
            origin_amount: self.origin_amount,
            currency: &self.currency,
            order_id: self.order_id,
            method_id: self.method_id,
            statement: &self.statement,
            crc,
        })
    }

    pub fn is_signed_with(&self, crc: &str) -> bool {
        signatures_match(&self.expected_sign(crc), &self.sign)
    }
}

/// `PUT /api/v1/transaction/verify`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequest {
    pub merchant_id: i64,
    pub pos_id: i64,
    pub session_id: String,
    pub amount: i64,
    pub currency: String,
    pub order_id: i64,
    pub sign: String,
}

/// `POST /api/v1/transaction/refund`, carrying one refund.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundRequest {
    pub request_id: String,
    pub refunds: Vec<RefundItem>,
    pub refunds_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url_status: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundItem {
    pub order_id: i64,
    pub session_id: String,
    pub amount: i64,
    pub description: String,
}

/// The refund status notification Przelewy24 posts to the refund's `urlStatus`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RefundNotification {
    pub order_id: i64,
    pub session_id: String,
    pub merchant_id: i64,
    pub request_id: String,
    pub refunds_uuid: String,
    pub amount: i64,
    pub currency: String,
    pub timestamp: i64,
    pub status: i64,
    pub sign: String,
}

impl RefundNotification {
    pub fn expected_sign(&self, crc: &str) -> String {
        sign(&RefundNotificationSign {
            order_id: self.order_id,
            session_id: &self.session_id,
            refunds_uuid: &self.refunds_uuid,
            merchant_id: self.merchant_id,
            amount: self.amount,
            currency: &self.currency,
            status: self.status,
            crc,
        })
    }

    pub fn is_signed_with(&self, crc: &str) -> bool {
        signatures_match(&self.expected_sign(crc), &self.sign)
    }

    /// `status`: `0` completed, `1` rejected.
    pub fn is_completed(&self) -> bool {
        self.status == 0
    }
}

/// A refund's state in `GET /api/v1/refund/by/orderId/{orderId}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefundStatus {
    Completed,
    Pending,
    AwaitingApproval,
    Rejected,
    Unknown(i64),
}

impl RefundStatus {
    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Completed,
            2 => Self::Pending,
            3 => Self::AwaitingApproval,
            4 => Self::Rejected,
            other => Self::Unknown(other),
        }
    }
}

/// A transaction's state in `GET /api/v1/transaction/by/sessionId/{sessionId}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionStatus {
    NoPayment,
    AdvancePayment,
    Paid,
    Returned,
    Unknown(i64),
}

impl TransactionStatus {
    pub fn from_code(code: i64) -> Self {
        match code {
            0 => Self::NoPayment,
            1 => Self::AdvancePayment,
            2 => Self::Paid,
            3 => Self::Returned,
            other => Self::Unknown(other),
        }
    }
}

impl Notification {
    /// The notification from the request's input, JSON or form-encoded: numbers may arrive as
    /// strings, and a missing or malformed field reads as empty, which fails the checksum.
    pub fn from_input(input: &serde_json::Value) -> Self {
        Self {
            merchant_id: integer(&input["merchantId"]),
            pos_id: integer(&input["posId"]),
            session_id: text(&input["sessionId"]),
            amount: integer(&input["amount"]),
            origin_amount: integer(&input["originAmount"]),
            currency: text(&input["currency"]),
            order_id: integer(&input["orderId"]),
            method_id: integer(&input["methodId"]),
            statement: text(&input["statement"]),
            sign: text(&input["sign"]),
        }
    }
}

impl RefundNotification {
    pub fn from_input(input: &serde_json::Value) -> Self {
        Self {
            order_id: integer(&input["orderId"]),
            session_id: text(&input["sessionId"]),
            merchant_id: integer(&input["merchantId"]),
            request_id: text(&input["requestId"]),
            refunds_uuid: text(&input["refundsUuid"]),
            amount: integer(&input["amount"]),
            currency: text(&input["currency"]),
            timestamp: integer(&input["timestamp"]),
            status: integer(&input["status"]),
            sign: text(&input["sign"]),
        }
    }
}

fn integer(value: &serde_json::Value) -> i64 {
    match value {
        serde_json::Value::Number(number) => number.as_i64().unwrap_or(-1),
        serde_json::Value::String(text) => text.trim().parse().unwrap_or(-1),
        _ => -1,
    }
}

fn text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CRC: &str = "fictional-crc-key";
    const SESSION: &str = "RR-000000123-abc";

    // The expected checksums were computed outside this crate with PHP's
    // `hash('sha384', json_encode($fields, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES))`.

    #[test]
    fn registration_signs_session_merchant_amount_currency_crc() {
        let fields = RegisterSign {
            session_id: SESSION,
            merchant_id: 100001,
            amount: 12345,
            currency: CURRENCY,
            crc: CRC,
        };

        assert_eq!(
            serde_json::to_string(&fields).unwrap(),
            r#"{"sessionId":"RR-000000123-abc","merchantId":100001,"amount":12345,"currency":"PLN","crc":"fictional-crc-key"}"#
        );
        assert_eq!(
            sign(&fields),
            "aa0e57cd924f76f498afa279997e6130ba0c5d18188878a30ae32d7c5d0723f7e9bd20ff7cd355feb40b483c0d9e056f"
        );
    }

    #[test]
    fn notification_signs_ten_fields_in_the_documented_order_with_unescaped_unicode_and_slashes() {
        let notification = notification();

        assert_eq!(
            notification.expected_sign(CRC),
            "3c2462df761fdd6fc2f41c30d5f2df441ca4b92b7ee10653f5757d29e97548a96f5e4f2d702fd64a6c0058721982e22e"
        );
    }

    #[test]
    fn verification_signs_session_order_amount_currency_crc() {
        let fields = VerifySign {
            session_id: SESSION,
            order_id: 900001,
            amount: 12345,
            currency: CURRENCY,
            crc: CRC,
        };

        assert_eq!(
            sign(&fields),
            "2371bd6c69d3a14e34a2ac11e1f489e33977e6f5f43faf9f64f35a4e563cb1359857ab862629b9b2c11e8f7c6365953d"
        );
    }

    #[test]
    fn refund_notification_signs_its_own_fields() {
        let mut notification = RefundNotification {
            order_id: 900001,
            session_id: SESSION.to_owned(),
            merchant_id: 100001,
            request_id: "request".to_owned(),
            refunds_uuid: "0f1e2d3c4b5a69788796a5b4c3d2e1f0".to_owned(),
            amount: 5000,
            currency: CURRENCY.to_owned(),
            timestamp: 1,
            status: 0,
            sign: String::new(),
        };
        let expected =
            "d7ddc1c36fe22f29c2ca3d553a3823795ea02c41268f1f1689ea30d90c5375c081afe39812f1f7a7ca85e0cce1289999";

        assert_eq!(notification.expected_sign(CRC), expected);
        notification.sign = expected.to_owned();
        assert!(notification.is_signed_with(CRC));
        assert!(notification.is_completed());
        notification.status = 1;
        assert!(!notification.is_signed_with(CRC));
    }

    #[test]
    fn the_three_messages_sign_different_fields() {
        let register = sign(&RegisterSign {
            session_id: SESSION,
            merchant_id: 900001,
            amount: 12345,
            currency: CURRENCY,
            crc: CRC,
        });
        let verify = sign(&VerifySign {
            session_id: SESSION,
            order_id: 900001,
            amount: 12345,
            currency: CURRENCY,
            crc: CRC,
        });

        assert_ne!(register, verify);
    }

    #[test]
    fn a_tampered_or_differently_keyed_notification_is_rejected() {
        let mut notification = notification();
        notification.sign = notification.expected_sign(CRC);
        assert!(notification.is_signed_with(CRC));
        assert!(!notification.is_signed_with("another-crc"));

        notification.amount += 1;
        assert!(!notification.is_signed_with(CRC));
    }

    #[test]
    fn php_escapes_line_and_paragraph_separators_even_unescaped() {
        assert_eq!(php_json("a\u{2028}b\u{2029}c"), "a\\u2028b\\u2029c");
    }

    #[test]
    fn signatures_compare_whole() {
        assert!(signatures_match("abc", "abc"));
        assert!(!signatures_match("abc", "abd"));
        assert!(!signatures_match("abc", "ab"));
        assert!(!signatures_match("abc", ""));
    }

    #[test]
    fn notifications_are_read_from_json_or_form_input() {
        let from_json = Notification::from_input(&json!({
            "merchantId": 100001, "posId": 100001, "sessionId": SESSION, "amount": 12345,
            "originAmount": 12345, "currency": "PLN", "orderId": 900001, "methodId": 25,
            "statement": "p24-TE-ST-00 Zamówienie/1", "sign": "x",
        }));
        let from_form = Notification::from_input(&json!({
            "merchantId": "100001", "posId": "100001", "sessionId": SESSION, "amount": "12345",
            "originAmount": "12345", "currency": "PLN", "orderId": "900001", "methodId": "25",
            "statement": "p24-TE-ST-00 Zamówienie/1", "sign": "x",
        }));

        assert_eq!(from_json.expected_sign(CRC), from_form.expected_sign(CRC));
        assert_eq!(from_json.expected_sign(CRC), notification().expected_sign(CRC));
        assert_eq!(Notification::from_input(&json!({})).amount, -1);
    }

    #[test]
    fn registration_body_uses_the_documented_names() {
        let body = serde_json::to_value(RegisterRequest {
            merchant_id: 1,
            pos_id: 2,
            session_id: "s".to_owned(),
            amount: 100,
            currency: CURRENCY.to_owned(),
            description: "d".to_owned(),
            email: "e@example.test".to_owned(),
            client: None,
            country: "PL".to_owned(),
            language: "pl".to_owned(),
            url_return: "r".to_owned(),
            url_status: "u".to_owned(),
            time_limit: 0,
            sign: "x".to_owned(),
        })
        .unwrap();

        for key in [
            "merchantId",
            "posId",
            "sessionId",
            "amount",
            "currency",
            "description",
            "email",
            "country",
            "language",
            "urlReturn",
            "urlStatus",
            "timeLimit",
            "sign",
        ] {
            assert!(body.get(key).is_some(), "{key}");
        }
        assert!(body.get("client").is_none());
    }

    #[test]
    fn operator_states_are_mapped() {
        assert_eq!(TransactionStatus::from_code(0), TransactionStatus::NoPayment);
        assert_eq!(TransactionStatus::from_code(2), TransactionStatus::Paid);
        assert_eq!(RefundStatus::from_code(1), RefundStatus::Completed);
        assert_eq!(RefundStatus::from_code(2), RefundStatus::Pending);
        assert_eq!(RefundStatus::from_code(3), RefundStatus::AwaitingApproval);
        assert_eq!(RefundStatus::from_code(4), RefundStatus::Rejected);
        assert_eq!(RefundStatus::from_code(9), RefundStatus::Unknown(9));
    }

    fn notification() -> Notification {
        Notification {
            merchant_id: 100001,
            pos_id: 100001,
            session_id: SESSION.to_owned(),
            amount: 12345,
            origin_amount: 12345,
            currency: CURRENCY.to_owned(),
            order_id: 900001,
            method_id: 25,
            statement: "p24-TE-ST-00 Zamówienie/1".to_owned(),
            sign: String::new(),
        }
    }
}
