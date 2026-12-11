//! The REST calls to Przelewy24. Every answer is one of three: what was asked for, a refusal the
//! operator stated, or no answer at all, whose outcome on the operator's side is unknown.

use laravel::http::client::{self, PendingRequest};
use serde::Deserialize;
use serde_json::Value;

use crate::config::{Credentials, Przelewy24Config};
use crate::protocol::{
    self, CURRENCY, RefundItem, RefundRequest, RefundStatus, RegisterRequest, RegisterSign, TransactionStatus,
    VerifyRequest, VerifySign,
};

/// The operator's answer to one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer<T> {
    Done(T),
    /// The operator answered and refused, so nothing was done on its side.
    Refused {
        status: u16,
        message: String,
    },
    /// No answer, a timeout or a server error: the request may or may not have taken effect.
    Unknown(String),
}

/// What a payment is registered with.
#[derive(Clone, Debug)]
pub struct Registration<'a> {
    pub session_id: &'a str,
    pub amount: i64,
    pub description: String,
    pub email: String,
    pub client: Option<String>,
    pub url_return: String,
    pub url_status: String,
}

/// A transaction as `transaction/by/sessionId` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub order_id: i64,
    pub status: TransactionStatus,
    pub amount: i64,
    pub currency: String,
}

/// One refund of a transaction as `refund/by/orderId` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorRefund {
    pub request_id: String,
    pub amount: i64,
    pub status: RefundStatus,
}

/// What `transaction/refund` made of a refund.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefundAnswer {
    /// `status: true`: the order to refund was taken.
    Accepted(String),
    /// The operator refused this refund, with its reason.
    Rejected(String),
    /// The request was invalid or unauthorized and never entered the operator's books.
    Failed(String),
    /// A request with this id exists already, or no answer arrived: ask for its status.
    Unknown(String),
}

pub struct Przelewy24Client {
    base_url: String,
    credentials: Credentials,
    timeout: laravel::time::ExactDuration,
    time_limit: i64,
}

impl Przelewy24Client {
    pub fn new(config: &Przelewy24Config, credentials: Credentials) -> Self {
        Self {
            base_url: config.base_url(),
            credentials,
            timeout: config.timeout,
            time_limit: config.time_limit.clamp(0, 99),
        }
    }

    /// A client for the configured account, `None` without complete credentials.
    pub fn from_config(config: &Przelewy24Config) -> Option<Self> {
        Some(Self::new(config, config.credentials()?))
    }

    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// The page the customer pays on for a registration token.
    pub fn payment_page(&self, token: &str) -> String {
        format!("{}/trnRequest/{token}", self.base_url)
    }

    /// `POST /api/v1/transaction/register`: the token of the payment page.
    pub async fn register(&self, registration: Registration<'_>) -> Answer<String> {
        let credentials = &self.credentials;
        let body = RegisterRequest {
            merchant_id: credentials.merchant_id,
            pos_id: credentials.pos_id,
            session_id: registration.session_id.to_owned(),
            amount: registration.amount,
            currency: CURRENCY.to_owned(),
            description: registration.description,
            email: registration.email,
            client: registration.client,
            country: "PL".to_owned(),
            language: "pl".to_owned(),
            url_return: registration.url_return,
            url_status: registration.url_status,
            time_limit: self.time_limit,
            sign: protocol::sign(&RegisterSign {
                session_id: registration.session_id,
                merchant_id: credentials.merchant_id,
                amount: registration.amount,
                currency: CURRENCY,
                crc: &credentials.crc,
            }),
        };

        match self
            .call(self.request("post", "/api/v1/transaction/register").json(body))
            .await
        {
            Ok((200, json)) => match json["data"]["token"].as_str().filter(|token| !token.is_empty()) {
                Some(token) => Answer::Done(token.to_owned()),
                None => Answer::Unknown("registration answered without a token".to_owned()),
            },
            Ok((status, json)) if is_refusal(status) => Answer::Refused {
                status,
                message: error_message(&json),
            },
            Ok((status, json)) => Answer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => Answer::Unknown(error),
        }
    }

    /// `PUT /api/v1/transaction/verify`: the confirmation that makes a notified payment final.
    pub async fn verify(&self, session_id: &str, order_id: i64, amount: i64) -> Answer<()> {
        let credentials = &self.credentials;
        let body = VerifyRequest {
            merchant_id: credentials.merchant_id,
            pos_id: credentials.pos_id,
            session_id: session_id.to_owned(),
            amount,
            currency: CURRENCY.to_owned(),
            order_id,
            sign: protocol::sign(&VerifySign {
                session_id,
                order_id,
                amount,
                currency: CURRENCY,
                crc: &credentials.crc,
            }),
        };

        match self
            .call(self.request("put", "/api/v1/transaction/verify").json(body))
            .await
        {
            Ok((200, json)) if json["data"]["status"] == "success" => Answer::Done(()),
            Ok((status, json)) if status == 200 || is_refusal(status) => Answer::Refused {
                status,
                message: error_message(&json),
            },
            Ok((status, json)) => Answer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => Answer::Unknown(error),
        }
    }

    /// `GET /api/v1/transaction/by/sessionId/{sessionId}`, `None` when there is no such transaction.
    pub async fn transaction(&self, session_id: &str) -> Answer<Option<Transaction>> {
        let request = self
            .request("get", "/api/v1/transaction/by/sessionId/{sessionId}")
            .url_parameters([("sessionId", session_id)]);

        match self.call(request).await {
            Ok((200, json)) => {
                let data = &json["data"];
                Answer::Done(Some(Transaction {
                    order_id: data["orderId"].as_i64().unwrap_or_default(),
                    status: TransactionStatus::from_code(data["status"].as_i64().unwrap_or(-1)),
                    amount: data["amount"].as_i64().unwrap_or_default(),
                    currency: data["currency"].as_str().unwrap_or_default().to_owned(),
                }))
            }
            Ok((404, _)) => Answer::Done(None),
            Ok((status, json)) => Answer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => Answer::Unknown(error),
        }
    }

    /// `POST /api/v1/transaction/refund` for one refund of one transaction.
    pub async fn refund(
        &self,
        request_id: &str,
        refunds_uuid: &str,
        item: RefundItem,
        url_status: Option<String>,
    ) -> RefundAnswer {
        let body = RefundRequest {
            request_id: request_id.to_owned(),
            refunds: vec![item],
            refunds_uuid: refunds_uuid.to_owned(),
            url_status,
        };

        match self
            .call(self.request("post", "/api/v1/transaction/refund").json(body))
            .await
        {
            Ok((201, json)) => {
                let refund = &json["data"][0];
                let message = refund["message"].as_str().unwrap_or_default().to_owned();

                match refund["status"].as_bool() {
                    Some(true) => RefundAnswer::Accepted(message),
                    Some(false) => RefundAnswer::Rejected(message),
                    None => RefundAnswer::Unknown("refund answered without a status".to_owned()),
                }
            }
            Ok((409, json)) => RefundAnswer::Rejected(
                json["error"][0]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| error_message(&json)),
            ),
            Ok((400, json)) => {
                let message = error_message(&json);

                if message.contains("already exists") || message.contains("Concurent") || message.contains("Concurrent")
                {
                    RefundAnswer::Unknown(message)
                } else {
                    RefundAnswer::Failed(message)
                }
            }
            Ok((401, json)) => RefundAnswer::Failed(error_message(&json)),
            Ok((status, json)) => RefundAnswer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => RefundAnswer::Unknown(error),
        }
    }

    /// `GET /api/v1/refund/by/orderId/{orderId}`: the transaction's refunds, none when it has none.
    pub async fn refunds(&self, order_id: i64) -> Answer<Vec<OperatorRefund>> {
        let order_id = order_id.to_string();
        let request = self
            .request("get", "/api/v1/refund/by/orderId/{orderId}")
            .url_parameters([("orderId", order_id.as_str())]);

        match self.call(request).await {
            Ok((200, json)) => Answer::Done(
                json["data"]["refunds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|refund| OperatorRefund {
                        request_id: refund["requestId"].as_str().unwrap_or_default().to_owned(),
                        amount: refund["amount"].as_i64().unwrap_or_default(),
                        status: RefundStatus::from_code(refund["status"].as_i64().unwrap_or(-1)),
                    })
                    .collect(),
            ),
            Ok((404, _)) => Answer::Done(Vec::new()),
            Ok((status, json)) => Answer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => Answer::Unknown(error),
        }
    }

    /// `GET /api/v1/testAccess`: whether the credentials open the API.
    pub async fn test_access(&self) -> Answer<()> {
        match self.call(self.request("get", "/api/v1/testAccess")).await {
            Ok((200, json)) if json["data"] == true => Answer::Done(()),
            Ok((status, json)) if status == 200 || is_refusal(status) => Answer::Refused {
                status,
                message: error_message(&json),
            },
            Ok((status, json)) => Answer::Unknown(format!("HTTP {status}: {}", error_message(&json))),
            Err(error) => Answer::Unknown(error),
        }
    }

    fn request(&self, method: &str, path: &str) -> PendingRequest {
        let base = client::base_url(&self.base_url)
            .basic_auth(self.credentials.pos_id.to_string(), &self.credentials.api_key)
            .accept_json()
            .timeout(self.timeout);

        match method {
            "post" => base.post(path),
            "put" => base.put(path),
            _ => base.get(path),
        }
    }

    /// The status and JSON body of the answer, or why there was none.
    async fn call(&self, request: PendingRequest) -> Result<(u16, Value), String> {
        match request.await {
            Ok(response) => {
                let json = response.json::<Value>().unwrap_or(Value::Null);

                Ok((response.status().as_u16(), json))
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

/// A 4xx answer is a statement from the operator that the request was not carried out.
fn is_refusal(status: u16) -> bool {
    (400..500).contains(&status) && status != 408 && status != 429
}

fn error_message(json: &Value) -> String {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: Option<Value>,
    }

    match serde_json::from_value::<ErrorBody>(json.clone())
        .ok()
        .and_then(|body| body.error)
    {
        Some(Value::String(message)) => message,
        Some(other) => other.to_string(),
        None => String::new(),
    }
}
