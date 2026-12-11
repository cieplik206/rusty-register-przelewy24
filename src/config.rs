//! The `przelewy24` configuration section, read from the environment.

use laravel::config::Section;

/// How the package talks to Przelewy24.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The test environment at `sandbox.przelewy24.pl`.
    Sandbox,
    /// Live payments at `secure.przelewy24.pl`.
    Production,
    /// A local page that stands in for the payment page; it never settles an order.
    Simulator,
}

/// `P24_*` settings. The method stays off until `P24_ENABLED` is set, so a store can install and
/// migrate the package before offering it.
#[derive(Clone, Debug, Section)]
pub struct Przelewy24Config {
    /// Offer the method at checkout.
    #[env("P24_ENABLED", default = false)]
    pub enabled: bool,

    /// `sandbox`, `production` or `simulator`.
    #[env("P24_MODE", default = "sandbox")]
    pub mode: String,

    #[env("P24_MERCHANT_ID")]
    pub merchant_id: Option<String>,

    #[env("P24_POS_ID")]
    pub pos_id: Option<String>,

    /// The CRC key the checksums are computed with.
    #[env("P24_CRC")]
    pub crc: Option<String>,

    /// The reports key (`secretId`) the REST API authenticates with.
    #[env("P24_API_KEY")]
    pub api_key: Option<String>,

    /// What the store's session ids start with.
    #[env("P24_SESSION_PREFIX", default = "RR")]
    pub session_prefix: String,

    /// The method's title at checkout.
    #[env("P24_TITLE", default = "Przelewy24")]
    pub title: String,

    #[env("P24_DESCRIPTION", default = "Szybki przelew, BLIK lub karta")]
    pub description: String,

    #[env("P24_SORT", default = 1)]
    pub sort: i64,

    /// Minutes the customer has to pay on the payment page, `0` for no limit.
    #[env("P24_TIME_LIMIT", default = 0)]
    pub time_limit: i64,

    /// Overrides the operator's address, for a local stand-in of the API.
    #[env("P24_BASE_URL")]
    pub base_url: Option<String>,

    #[env("P24_TIMEOUT", seconds, default = 20)]
    pub timeout: laravel::time::ExactDuration,
}

/// Merchant credentials, present only when all four are set.
#[derive(Clone, Debug)]
pub struct Credentials {
    pub merchant_id: i64,
    pub pos_id: i64,
    pub crc: String,
    pub api_key: String,
}

impl Przelewy24Config {
    /// The mode named by `P24_MODE`; anything unrecognised is treated as the sandbox, never as live.
    pub fn mode(&self) -> Mode {
        match self.mode.trim().to_ascii_lowercase().as_str() {
            "production" | "live" => Mode::Production,
            "simulator" => Mode::Simulator,
            _ => Mode::Sandbox,
        }
    }

    pub fn credentials(&self) -> Option<Credentials> {
        fn filled(value: &Option<String>) -> Option<&str> {
            value.as_deref().map(str::trim).filter(|value| !value.is_empty())
        }

        Some(Credentials {
            merchant_id: filled(&self.merchant_id)?.parse().ok()?,
            pos_id: filled(&self.pos_id)?.parse().ok()?,
            crc: filled(&self.crc)?.to_owned(),
            api_key: filled(&self.api_key)?.to_owned(),
        })
    }

    /// Whether checkout may offer the method: switched on, and either complete credentials or the
    /// simulator outside production.
    pub fn is_available(&self) -> bool {
        if !self.enabled {
            return false;
        }

        match self.mode() {
            Mode::Simulator => !laravel::config().app.env.is_production(),
            Mode::Sandbox | Mode::Production => self.credentials().is_some(),
        }
    }

    pub fn is_simulator(&self) -> bool {
        self.mode() == Mode::Simulator
    }

    pub fn base_url(&self) -> String {
        if let Some(url) = self.base_url.as_deref().filter(|url| !url.is_empty()) {
            return url.trim_end_matches('/').to_owned();
        }

        match self.mode() {
            Mode::Production => "https://secure.przelewy24.pl".to_owned(),
            Mode::Sandbox | Mode::Simulator => "https://sandbox.przelewy24.pl".to_owned(),
        }
    }
}

/// The section as the running application holds it.
pub fn current() -> Przelewy24Config {
    laravel::config().section::<Przelewy24Config>().clone()
}
