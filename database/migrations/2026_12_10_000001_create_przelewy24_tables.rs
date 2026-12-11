// The package's tables. Uniqueness and the allowed states live in the database, so concurrent
// requests and restarted workers cannot place, settle or refund twice.
use laravel::db::{self, Transaction};

pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        "CREATE TABLE p24_payments (
            id BIGSERIAL PRIMARY KEY,
            cart_id INTEGER NOT NULL UNIQUE,
            order_id INTEGER UNIQUE REFERENCES orders (id) ON DELETE RESTRICT,
            session_id VARCHAR(100) UNIQUE,
            amount BIGINT NOT NULL DEFAULT 0 CHECK (amount >= 0),
            currency CHAR(3) NOT NULL DEFAULT 'PLN',
            status VARCHAR(20) NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'paid', 'reconcile')),
            redirect_url TEXT,
            registered_at TIMESTAMP(0) WITHOUT TIME ZONE,
            simulated_at TIMESTAMP(0) WITHOUT TIME ZONE,
            p24_order_id BIGINT UNIQUE,
            paid_at TIMESTAMP(0) WITHOUT TIME ZONE,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE,
            updated_at TIMESTAMP(0) WITHOUT TIME ZONE,
            CHECK (order_id IS NULL OR session_id IS NOT NULL)
        );

        CREATE TABLE p24_registrations (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT NOT NULL REFERENCES p24_payments (id) ON DELETE CASCADE,
            outcome VARCHAR(20) NOT NULL
                CHECK (outcome IN ('registered', 'refused', 'unknown', 'simulated', 'already_paid')),
            http_status INTEGER,
            message TEXT,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE
        );
        CREATE INDEX p24_registrations_payment_id_index ON p24_registrations (payment_id);

        CREATE TABLE p24_notifications (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT REFERENCES p24_payments (id) ON DELETE SET NULL,
            session_id VARCHAR(100) NOT NULL,
            p24_order_id BIGINT NOT NULL,
            merchant_id BIGINT NOT NULL,
            pos_id BIGINT NOT NULL,
            amount BIGINT NOT NULL,
            origin_amount BIGINT NOT NULL,
            currency VARCHAR(3) NOT NULL,
            method_id BIGINT NOT NULL,
            outcome VARCHAR(30) NOT NULL,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE
        );
        CREATE INDEX p24_notifications_session_id_index ON p24_notifications (session_id);

        CREATE TABLE p24_settlements (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT NOT NULL UNIQUE REFERENCES p24_payments (id) ON DELETE RESTRICT,
            order_id INTEGER NOT NULL REFERENCES orders (id) ON DELETE RESTRICT,
            p24_order_id BIGINT NOT NULL UNIQUE,
            amount BIGINT NOT NULL CHECK (amount > 0),
            kind VARCHAR(20) NOT NULL CHECK (kind IN ('settled', 'reconcile')),
            invoice_id INTEGER REFERENCES invoices (id) ON DELETE RESTRICT,
            order_transaction_id INTEGER UNIQUE REFERENCES order_transactions (id) ON DELETE RESTRICT,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE,
            CHECK ((kind = 'settled') = (order_transaction_id IS NOT NULL))
        );

        CREATE TABLE p24_refunds (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT NOT NULL REFERENCES p24_payments (id) ON DELETE RESTRICT,
            order_id INTEGER NOT NULL REFERENCES orders (id) ON DELETE RESTRICT,
            refund_id INTEGER UNIQUE REFERENCES refunds (id) ON DELETE RESTRICT,
            amount BIGINT NOT NULL CHECK (amount > 0),
            request_id VARCHAR(45) NOT NULL UNIQUE,
            refunds_uuid VARCHAR(35) NOT NULL UNIQUE,
            status VARCHAR(20) NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued', 'sending', 'unknown', 'accepted', 'completed', 'rejected', 'failed')),
            attempts INTEGER NOT NULL DEFAULT 0,
            operator_message TEXT,
            last_error TEXT,
            sent_at TIMESTAMP(0) WITHOUT TIME ZONE,
            accepted_at TIMESTAMP(0) WITHOUT TIME ZONE,
            completed_at TIMESTAMP(0) WITHOUT TIME ZONE,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE,
            updated_at TIMESTAMP(0) WITHOUT TIME ZONE
        );
        CREATE INDEX p24_refunds_payment_id_index ON p24_refunds (payment_id);"
    )
    .unprepared()
    .await?;

    Ok(())
}
