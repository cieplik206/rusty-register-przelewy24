//! `przelewy24:*` commands.

use laravel::console::{Console, command};

use crate::client::{Answer, Przelewy24Client};
use crate::config;
use crate::money;

/// Sends queued Przelewy24 refunds and asks the operator about those still open.
#[command("przelewy24:refunds")]
pub async fn reconcile_refunds(console: &mut Console) -> laravel::Result<()> {
    for request in crate::refunds::advance_open().await? {
        console.line(format!(
            "{} {} {}",
            request.request_id,
            money::format(request.amount),
            request.status
        ));
    }

    Ok(())
}

/// Checks the configured Przelewy24 credentials with `testAccess`.
#[command("przelewy24:check")]
pub async fn check_access(console: &mut Console) -> laravel::Result<()> {
    let config = config::current();
    console.line(format!(
        "mode: {:?}, enabled: {}, available: {}",
        config.mode(),
        config.enabled,
        config.is_available()
    ));

    let Some(client) = Przelewy24Client::from_config(&config) else {
        console.error("Brak kompletnych danych dostępowych (P24_MERCHANT_ID, P24_POS_ID, P24_CRC, P24_API_KEY).");
        return Ok(());
    };

    match client.test_access().await {
        Answer::Done(()) => console.success("testAccess: OK"),
        Answer::Refused { status, message } => console.error(format!("testAccess odrzucony: HTTP {status} {message}")),
        Answer::Unknown(message) => console.error(format!("testAccess bez odpowiedzi: {message}")),
    }

    Ok(())
}
