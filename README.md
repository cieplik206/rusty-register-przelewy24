# rusty-register-przelewy24

The Przelewy24 payment method for [Rusty Register](https://github.com/cieplik206/rusty-register)
stores, as one installable Rust package with its own migrations, configuration, routes, views and
commands. It speaks Przelewy24 REST API 1.0 (`/api/v1`) and is **off until switched on**.

Requires `rusty-register` 0.1 (with its payment gateway registry, `rusty_register::payment::gateways`).
Checkout offers the method through that registry. One gap is left in core: admin permissions for
the package's refunds page (see [Refunds](#refunds)).

## What it does

- **Checkout.** The package registers `przelewy24` in core's payment gateway registry. Checkout
  lists the method while it is switched on, its credentials are complete and the cart is in PLN.
  When the customer places the order, core creates one order (also under a double submit). The
  package then gives the order one stable `sessionId`, sets it to `pending_payment` and sends
  the customer to `/przelewy24/pay/{session}`. That page registers the session with Przelewy24
  once and redirects to the operator. A second click, a refresh or a retry after a lost answer
  reuses the same order and session. Cart and "buy now" carts both work.
- **Earlier redirect.** `/przelewy24/redirect` still places the order itself, for links sent out
  before checkout offered the method. It follows the same rules.
- **Return.** `/przelewy24/return/{session}` only shows where the payment stands. Coming back
  settles nothing.
- **Notification.** `POST /przelewy24/status` checks the signature, merchant and POS ids, that
  the session belongs to an order, the currency (PLN) and the amount in grosze. Only then does
  it call `transaction/verify`. Only after a positive verify does it, in one database
  transaction, record one `order_transactions` row tied to the order and its invoice, create the
  invoice if the order has none, and move the order to `processing`. Repeated and concurrent
  notifications change nothing. A payment for a canceled order is recorded for reconciliation,
  and the order stays canceled.
- **Refunds.** A refund made on core's refund screen for an order paid through Przelewy24 is
  sent to the operator with a durable `requestId`. Partial refunds are supported, and refunds
  above what Przelewy24 can still return are refused. A lost answer is never resent blindly:
  the package asks the operator first (see [Refunds](#refunds)).
- **Simulator.** `P24_MODE=simulator` is a local page for practising the way back from the
  payment. It settles nothing and is refused when `APP_ENV=production`.

## Install

The store adds one dependency and registers one provider. Nothing in core is edited, and the
checkout template is not replaced.

1. Add the package to the store's `Cargo.toml`:

   ```toml
   [dependencies]
   rusty-register = "0.1"
   rusty-register-przelewy24 = "0.1"
   ```

2. Register the provider next to core's. It registers the payment gateway itself, in any
   provider order:

   ```rust
   use rusty_register::RustyRegisterServiceProvider;
   use rusty_register_przelewy24::Przelewy24ServiceProvider;

   Application::configure().with_providers(|providers| {
       providers.add(RustyRegisterServiceProvider);
       providers.add(Przelewy24ServiceProvider);
   })
   ```

3. Create the package's tables:

   ```bash
   cargo run -- migrate
   ```

4. Copy the variables from [`.env.example`](.env.example) into the store's `.env`. The values
   there are fictional. Put in the store's own data from the Przelewy24 panel, then switch the
   method on with `P24_ENABLED=true`. Until then checkout does not offer it. Setting
   `P24_ENABLED=false`, or removing a key, takes it off again.

5. Check the credentials against the operator without charging anything:

   ```bash
   cargo run -- przelewy24:check
   ```

   It prints the mode, whether the method is enabled and available, and the result of
   `testAccess`.

6. Run the queue worker and the scheduler, as the store already does for core. Refunds are a
   queued job, and `przelewy24:refunds` runs every 15 minutes to follow refunds still open.

`host/` is a minimal store set up exactly this way. `host/check.sh` installs it outside this
repository and buys a product with it (see [Tests](#tests)).

## Configuration

| Variable | Default | |
| --- | --- | --- |
| `P24_ENABLED` | `false` | The switch. Off: checkout neither lists nor accepts the method (403), and the earlier redirect places nothing. |
| `P24_MODE` | `sandbox` | `sandbox` (sandbox.przelewy24.pl), `production` (secure.przelewy24.pl) or `simulator`. |
| `P24_MERCHANT_ID`, `P24_POS_ID`, `P24_CRC`, `P24_API_KEY` | empty | All four are required. If any is missing, the method is off even when switched on. |
| `P24_SESSION_PREFIX` | `RR` | Starts every `sessionId`: `{prefix}-{order}-{random}`. |
| `P24_TITLE`, `P24_DESCRIPTION`, `P24_SORT` | | How checkout lists the method. |
| `P24_TIME_LIMIT` | `0` | Minutes the customer has to pay, 0–99 (0: the operator's default). |
| `P24_TIMEOUT` | `20` | Seconds to wait for the operator. |
| `P24_BASE_URL` | | A local stand-in of the API instead of the operator. Only for tests and the install check. |

Przelewy24 must reach the store's `APP_URL`. Registration gives the operator
`{APP_URL}/przelewy24/status` for payments and `{APP_URL}/przelewy24/refunds/status` for
refunds. Both routes accept the operator's POST without a CSRF token: the signature protects them.

Only PLN carts are accepted. A cart in another currency is sent back to checkout with a message.

## Routes

| Route | |
| --- | --- |
| `GET /przelewy24/redirect` | The earlier redirect: places the order and opens its payment. Keeps the "buy now" cart. |
| `GET /przelewy24/pay/{session}` | Opens, or reopens, the payment page of an order still awaiting payment. |
| `GET /przelewy24/return/{session}` | Where the operator sends the customer back. |
| `POST /przelewy24/status` | Payment notification. |
| `POST /przelewy24/refunds/status` | Refund notification. |
| `GET`, `POST /przelewy24/simulator/{session}` | The simulator. Signed links only, `P24_MODE=simulator` only. |
| `GET {admin}/przelewy24/refunds` | Refunds sent to Przelewy24. |
| `POST {admin}/przelewy24/refunds/{refund}` | Asks the operator about a refund still open. |

## Data

PostgreSQL. Amounts are stored in grosze. The order's state stays in core. The payment, each
registration attempt, each notification, the settlement and each refund request have their own
tables:

| Table | Holds | Enforced in the database |
| --- | --- | --- |
| `p24_payments` | one payment per cart and per order, its `sessionId`, amount, state | unique cart, order, session and Przelewy24 order id |
| `p24_registrations` | every `transaction/register` call and how it ended | belongs to a payment |
| `p24_notifications` | every notification received, accepted or not, and why | |
| `p24_settlements` | the one settlement of a payment, its invoice and transaction | unique payment, Przelewy24 order id and order transaction |
| `p24_refunds` | every refund request, its `requestId` and state | unique `requestId`, `refundsUuid` and core refund |

Placing, opening and settling lock the order row and then the payment row. Every repeat, whether
a second click, a concurrent notification or a restarted process, finds the same rows and
changes nothing.

## Refunds

Refunds use core's existing refund screen and permission. Nothing extra needs wiring.

1. A user with `sales.refunds.create` (Sales → Refunds → Create) refunds an order paid through
   Przelewy24, wholly or partly.
2. In the same database transaction as core's refund, the package checks that the amount fits in
   what Przelewy24 can still return. That is the payment minus every refund not rejected. Above
   it, the whole refund is rolled back with a message. It then records a refund request with a
   new `requestId` and queues the job that sends it.
3. The job sends `POST /api/v1/transaction/refund` and records what came back:

   | State | Meaning | Next |
   | --- | --- | --- |
   | `queued` | not sent yet, or sent and confirmed lost | the job, or `przelewy24:refunds`, sends it |
   | `sending` | the request is on its way | a re-run or a restarted process treats it as `unknown` |
   | `unknown` | no answer, a timeout or a 5xx | asked about through `refund/by/orderId`, never resent blindly |
   | `accepted` | the operator took it (status 2 or 3) | waits for the notification, or is asked again |
   | `completed` | the operator confirmed it (status 1 or the notification) | final |
   | `rejected` | the operator refused it | final; the amount is free again |
   | `failed` | the operator refused the request itself (4xx) | not sent again; the amount is free again |

   A refund the operator has no record of after 30 minutes is sent again under the same
   `requestId`. That is the only resend.
4. `{admin}/przelewy24/refunds` shows each request's order, amount, `requestId`, state, attempts
   and the operator's message, with a button that asks the operator about an open one.

A refund the operator refuses stays recorded in core. The page shows it as refused, and staff
decide what to do with it.

**Permissions.** Core does not yet let a package add its route names to the ACL. The
`{admin}/przelewy24/refunds` page therefore opens only for roles with all permissions. The
refunds themselves need only `sales.refunds.create`.

## Simulator, sandbox and production

- **Simulator** (`P24_MODE=simulator`) needs no credentials and calls no API. The payment page is
  a signed local page whose buttons lead back to the return page as if paid or abandoned. It
  never settles an order. An order "paid" there stays `pending_payment`, with only
  `simulated_at` set. It is refused when `APP_ENV=production`, and its links fail outside that
  mode.
- **Sandbox** (`P24_MODE=sandbox`) uses `https://sandbox.przelewy24.pl` with the sandbox
  credentials from the Przelewy24 panel. Its test payments move no money. **This package has
  not been run against the sandbox**, because no sandbox credentials were available. To try it,
  set the sandbox credentials and run `przelewy24:check`. Then buy something with a test
  payment and check that the notification reaches `{APP_URL}/przelewy24/status` (the operator
  must reach the store, for example through a tunnel).
- **Production** (`P24_MODE=production`) uses `https://secure.przelewy24.pl`.

## Logs

Each step logs the order's increment id or the `sessionId`, which itself carries the increment id
(`{prefix}-{order}-{random}`), so an attempt can be followed to its order. Examples:
`przelewy24: order placed, waiting for payment`, `payment registered`, `registration unanswered`,
`notification settled`, `notification verify_refused`, `refund sent`. Logs never contain the CRC key, the API key, the
signature, card or account data, or the customer's e-mail.

## Tests

No test reaches Przelewy24 or charges a card or an account. Feature tests answer the API with
an in-process fake (`client::fake()`). The install check runs a local stand-in
(`host/mock_p24.py`).

```bash
cargo fmt --check
```

```bash
cargo clippy --all-targets -- -D warnings
```

```bash
TEST_DATABASE_URL=postgres://postgres@127.0.0.1:5432/p24_testing cargo test --locked
```

- `src/protocol.rs`, `src/money.rs`: unit tests of the operator contract. They cover each
  signature's fields and order, checked against PHP's `json_encode`, and grosze.
- `tests/contract.rs`: every API call the package makes, as sent and as understood.
- `tests/payments.rs`, `tests/checkout.rs`, `tests/refunds.rs`: the money scenarios through the
  real provider, core and PostgreSQL. The customer chooses the method through checkout's
  `payment-methods`. Each test runs in a transaction that is rolled back.

`TEST_DATABASE_URL` must name a database the suite may empty.

### Install check

`host/check.sh` copies `host/` outside the repository and installs the package there, from this
checkout or from GitHub at `PLUGIN_GIT_REV`. It then:

- builds the store and runs core's installer on a fresh PostgreSQL database;
- checks that the method is off by default and without a key;
- serves the store and buys one simple product through HTTP and the storefront's own checkout.
  Checkout lists Przelewy24, `payment-methods` selects it and `orders.store` places the order.
  Nothing is written to the database by hand.
- submits the order three times concurrently, opens the payment page three times concurrently
  and sends the signed notification three times concurrently. It checks that each had exactly
  one effect: one order, one registration, and one transaction after the operator's verify;
- checks that the order total, the registered amount, the verified amount and the transaction
  agree in grosze;
- repeats the notification after settlement and checks that it is a duplicate, with still one
  transaction and one invoice, and the order paid and `processing`;
- checks a forged notification and the logs;
- restarts the store switched off and checks that checkout refuses the method (403) and that
  nothing is placed.

It needs `psql` and `python3`.

```bash
POSTGRES_URL=postgres://postgres@127.0.0.1:5432 host/check.sh
```

```bash
PLUGIN_GIT_REV=<commit> WORK_DIR=/tmp/p24-host host/check.sh
```

It drops and recreates only `p24_host_check` (or `HOST_DATABASE`, which must start with
`p24_host_check`).

## CI

`.github/workflows/ci.yml` has three jobs:

- `lint`: fmt, clippy and the list of files `cargo package` would publish;
- `test`: `cargo test --locked` against a PostgreSQL service;
- `install`: `host/check.sh` against its own PostgreSQL service and the local stand-in.

No job needs a secret.

## License

MIT. See [LICENSE](LICENSE).

Przelewy24 is a trademark of its owner. This package is not affiliated with or endorsed by
PayPro S.A. `public/przelewy24.svg` is a plain text badge drawn for this package, not the
operator's official logo.
