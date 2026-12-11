#!/usr/bin/env bash
# Installs rusty-register-przelewy24 into a minimal store outside this repository, the way the
# README tells a store to, then checks it on a running server against PostgreSQL and a local
# stand-in of the Przelewy24 API (mock_p24.py): one simple-product purchase settled once under
# concurrent clicks and notifications, and the method switched off or without a key.
#
# The customer chooses Przelewy24 in the storefront's checkout (`payment-methods`), places the
# order with `orders.store`, which the package's gateway answers with its payment page, and the
# operator's confirmation and verification are played by the stand-in. Nothing is written to the
# database by hand.
#
# Env: POSTGRES_URL (default postgres://postgres@127.0.0.1:5432), HOST_DATABASE (default
# p24_host_check, dropped and recreated), HOST_PORT (8790), MOCK_PORT (8791), PLUGIN_GIT_REV
# (install the package from GitHub at this revision instead of this checkout), WORK_DIR.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
POSTGRES_URL="${POSTGRES_URL:-postgres://postgres@127.0.0.1:5432}"
DATABASE="${HOST_DATABASE:-p24_host_check}"
PORT="${HOST_PORT:-8790}"
MOCK_PORT="${MOCK_PORT:-8791}"
URL="http://127.0.0.1:$PORT"
MOCK="http://127.0.0.1:$MOCK_PORT"
WORK="${WORK_DIR:-$(mktemp -d)}"
APP="$WORK/shop"
LOGS="$WORK/logs"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

# Fictional credentials, known only to the local stand-in.
MERCHANT_ID=100001
POS_ID=100001
CRC=fictional-crc-key
API_KEY=fictional-api-key

[[ "$DATABASE" =~ ^p24_host_check[a-z0-9_]*$ ]] || {
    echo "refusing database '$DATABASE': the check only drops p24_host_check*" >&2
    exit 2
}

step() { echo "== $*"; }
fail() {
    echo "FAILED: $*" >&2
    exit 1
}
sql() { psql "$POSTGRES_URL/$DATABASE" -Atc "$1"; }

PIDS=()
cleanup() { for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done; }
trap cleanup EXIT

step "a store outside the repository: $APP"
rm -rf "$APP" "$LOGS"
mkdir -p "$APP" "$LOGS"
cp -r "$ROOT/host/src" "$ROOT/host/Cargo.toml" "$APP/"
cp -r "$ROOT/.cargo" "$APP/.cargo"
cp "$ROOT/Cargo.lock" "$APP/Cargo.lock"
printf '\n[workspace]\n' >>"$APP/Cargo.toml"
if [[ -n "${PLUGIN_GIT_REV:-}" ]]; then
    sed -i "s|^rusty-register-przelewy24 = .*|rusty-register-przelewy24 = { git = \"https://github.com/cieplik206/rusty-register-przelewy24\", rev = \"$PLUGIN_GIT_REV\" }|" "$APP/Cargo.toml"
else
    sed -i "s|^rusty-register-przelewy24 = .*|rusty-register-przelewy24 = { path = \"$ROOT\" }|" "$APP/Cargo.toml"
fi
grep -E '^rusty-register' "$APP/Cargo.toml"
cd "$APP"

step "build"
cargo build --quiet
BIN="$CARGO_TARGET_DIR/debug/shop"

step "routes"
"$BIN" route:list >"$LOGS/routes.txt" 2>&1 || fail "route:list: $(head -3 "$LOGS/routes.txt")"
for route in "przelewy24/redirect" "przelewy24/pay/{session}" "przelewy24/return/{session}" "przelewy24/status" \
    "przelewy24/simulator/{session}" "przelewy24/refunds/status" "admin/przelewy24/refunds"; do
    grep -qF "$route" "$LOGS/routes.txt" || fail "route $route is not registered"
done
grep -c przelewy24 "$LOGS/routes.txt" | xargs echo "przelewy24 routes:"

step "publish the host's views, configure, install"
"$BIN" rusty-register:publish --no-interaction >/dev/null
cat >.env <<EOF
APP_NAME=Shop
APP_ENV=local
APP_KEY=
APP_DEBUG=true
APP_URL=$URL
APP_CURRENCY=PLN
DATABASE_URL=$POSTGRES_URL/$DATABASE
QUEUE_CONNECTION=sync
SESSION_DRIVER=file
CACHE_STORE=memory
MAIL_MAILER=log
EOF
"$BIN" key:generate --no-interaction >/dev/null
psql "$POSTGRES_URL/postgres" -v ON_ERROR_STOP=1 -q -c "DROP DATABASE IF EXISTS \"$DATABASE\" WITH (FORCE)" \
    -c "CREATE DATABASE \"$DATABASE\" TEMPLATE template0 ENCODING 'UTF8'"
"$BIN" bagisto:install --no-interaction --demo-samples >"$LOGS/install.log" 2>&1 || fail "bagisto:install, see $LOGS/install.log"
for table in p24_payments p24_registrations p24_notifications p24_settlements p24_refunds; do
    [[ "$(sql "select to_regclass('$table') is not null")" == t ]] || fail "table $table missing after migrate"
done
[[ "$(sql "select count(*) from migrations where migration like '%create_przelewy24_tables%'")" -eq 1 ]] \
    || fail "the package's migration was not recorded"
[[ "$(sql "select code from currencies order by id limit 1")" == PLN ]] || fail "the store is not in PLN"
echo "migrated: $(sql "select count(*) from migrations") migrations, package tables present"

step "the method off by default"
"$BIN" przelewy24:check 2>&1 | tee "$LOGS/check-default.txt"
grep -q "enabled: false, available: false" "$LOGS/check-default.txt" || fail "the method is not off by default"
P24_ENABLED=true P24_MERCHANT_ID=$MERCHANT_ID P24_POS_ID=$POS_ID P24_CRC=$CRC "$BIN" przelewy24:check 2>&1 \
    | tee "$LOGS/check-nokey.txt"
grep -q "enabled: true, available: false" "$LOGS/check-nokey.txt" || fail "a missing key does not switch the method off"

step "local operator stand-in on $MOCK"
python3 "$ROOT/host/mock_p24.py" "$MOCK_PORT" "$LOGS/operator.jsonl" "$POS_ID" "$API_KEY" "$CRC" &
PIDS+=($!)
for _ in $(seq 50); do curl -s -o /dev/null "$MOCK/" && break; sleep 0.2; done
P24_ENABLED=true P24_MERCHANT_ID=$MERCHANT_ID P24_POS_ID=$POS_ID P24_CRC=$CRC P24_API_KEY=$API_KEY \
    P24_BASE_URL=$MOCK "$BIN" przelewy24:check 2>&1 | tee "$LOGS/check-on.txt"
grep -q "testAccess: OK" "$LOGS/check-on.txt" || fail "testAccess against the stand-in"

serve() {
    "$BIN" serve --host 127.0.0.1 --port "$PORT" >"$LOGS/serve-$1.log" 2>&1 &
    SERVER=$!
    PIDS+=("$SERVER")
    for _ in $(seq 120); do curl -fs -o /dev/null "$URL/up" && return 0; sleep 1; done
    fail "the store did not start, see $LOGS/serve-$1.log"
}

JAR="$LOGS/cookies.txt"
TOKEN=""
api() {
    curl -s -b "$JAR" -c "$JAR" -H "Accept: application/json" -H "Content-Type: application/json" \
        -H "X-XSRF-TOKEN: $TOKEN" -X "$1" "$URL$2" ${3:+-d "$3"} "${@:4}"
}
# The host's `orders.store`, read-only on the cookie jar so concurrent calls can share it.
place_order() {
    curl -s -b "$JAR" -H "Accept: application/json" -H "Content-Type: application/json" \
        -H "X-XSRF-TOKEN: $TOKEN" -X POST "$URL/api/checkout/onepage/orders" -d '{}' \
        | python3 -c 'import json,sys; print(json.load(sys.stdin).get("data", {}).get("redirect_url", ""))'
}
cart_ready() {
    rm -f "$JAR"
    curl -s -o /dev/null -c "$JAR" -b "$JAR" "$URL/"
    # The token the storefront's scripts send back, from its XSRF-TOKEN cookie.
    TOKEN=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$JAR" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
    [[ -n "$TOKEN" ]] || fail "no XSRF-TOKEN cookie from the storefront"
    CART_ID=$(api POST /api/checkout/cart "{\"product_id\": $PRODUCT, \"quantity\": 1}" \
        | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')
    local address='{"first_name":"Jan","last_name":"Testowy","email":"jan.testowy@example.test","address":["ul. Przykladowa 1"],"city":"Testowo","postcode":"00-000","phone":"000000000","country":"US","state":"CA"}'
    api POST /api/checkout/onepage/addresses "{\"billing\": $(sed 's/}$/,"use_for_shipping":true}/' <<<"$address"), \"shipping\": $address}" >/dev/null
    api POST /api/checkout/onepage/shipping-methods '{"shipping_method":"free_free"}' >"$LOGS/methods-$CART_ID.json"
}
select_przelewy24() {
    api POST /api/checkout/onepage/payment-methods '{"payment":{"method":"przelewy24"}}' -w '%{http_code}' -o /dev/null
}
location() { curl -s -o /dev/null -w '%{redirect_url}' -b "$JAR" "$URL$1"; }

PRODUCT=$(sql "select p.id from products p join product_flat f on f.product_id = p.id
    join product_inventories i on i.product_id = p.id
    where p.type = 'simple' and f.status and f.visible_individually and f.channel = 'default' and f.locale = 'en'
      and i.qty > 5 order by p.id limit 1")
[[ -n "$PRODUCT" ]] || fail "no simple product in stock"

step "switched on: a simple-product purchase"
P24_ENABLED=true P24_MERCHANT_ID=$MERCHANT_ID P24_POS_ID=$POS_ID P24_CRC=$CRC P24_API_KEY=$API_KEY \
    P24_BASE_URL=$MOCK P24_SESSION_PREFIX=CHK serve on
cart_ready
grep -q '"przelewy24"' "$LOGS/methods-$CART_ID.json" || fail "checkout does not list the method"
[[ "$(select_przelewy24)" == 200 ]] || fail "checkout refused to select the method"
echo "checkout lists Przelewy24 and the customer selected it"
CLICKS=()
for i in 1 2 3; do place_order >"$LOGS/order-$i.txt" & CLICKS+=($!); done
wait "${CLICKS[@]}"
cat "$LOGS"/order-*.txt
PAY_URL=$(cat "$LOGS"/order-*.txt | grep "/przelewy24/pay/" | sort -u)
[[ -n "$PAY_URL" && "$(wc -l <<<"$PAY_URL")" -eq 1 ]] || fail "orders.store did not answer with one payment page"
[[ "$(sql "select count(*) from orders where cart_id = $CART_ID")" -eq 1 ]] || fail "concurrent order submissions placed more than one order"
SESSION=$(sql "select session_id from p24_payments where cart_id = $CART_ID")
ORDER_ID=$(sql "select order_id from p24_payments where cart_id = $CART_ID")
[[ "$(sql "select status from orders where id = $ORDER_ID")" == pending_payment ]] || fail "the order is not waiting for payment"
[[ "$PAY_URL" == "$URL/przelewy24/pay/$SESSION" ]] || fail "orders.store sent the customer to $PAY_URL"

CLICKS=()
for i in 1 2 3; do location "${PAY_URL#"$URL"}" >"$LOGS/pay-$i.txt" & CLICKS+=($!); done
wait "${CLICKS[@]}"
for i in 1 2 3; do grep -q "^$MOCK/trnRequest/MOCK" "$LOGS/pay-$i.txt" || fail "pay $i: $(cat "$LOGS/pay-$i.txt")"; done
[[ "$(grep -c '"/api/v1/transaction/register"' "$LOGS/operator.jsonl")" -eq 1 ]] || fail "concurrent clicks registered more than once"

[[ "$(location "/przelewy24/return/$SESSION")" == "" ]] || fail "the return before the notification redirected"
[[ "$(sql "select count(*) from order_transactions where order_id = $ORDER_ID")" -eq 0 ]] || fail "the return settled the order"

AMOUNT=$(sql "select amount from p24_payments where cart_id = $CART_ID")
NOTIFICATION=$(python3 - "$MERCHANT_ID" "$POS_ID" "$SESSION" "$AMOUNT" "$CRC" <<'EOF'
import hashlib, json, sys
merchant, pos, session, amount, crc = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], int(sys.argv[4]), sys.argv[5]
fields = {"merchantId": merchant, "posId": pos, "sessionId": session, "amount": amount, "originAmount": amount,
          "currency": "PLN", "orderId": 880001, "methodId": 25, "statement": "p24-CH-EC-K0"}
text = json.dumps({**fields, "crc": crc}, separators=(",", ":"), ensure_ascii=False)
print(json.dumps({**fields, "sign": hashlib.sha384(text.encode()).hexdigest()}))
EOF
)
CLICKS=()
for i in 1 2 3; do
    curl -s -o "$LOGS/notify-$i.json" -w '%{http_code}\n' -H "Content-Type: application/json" \
        -d "$NOTIFICATION" "$URL/przelewy24/status" >"$LOGS/notify-$i.status" &
    CLICKS+=($!)
done
wait "${CLICKS[@]}"
cat "$LOGS"/notify-*.json; echo
[[ "$(sql "select count(*) from order_transactions where order_id = $ORDER_ID")" -eq 1 ]] || fail "concurrent notifications did not settle exactly once"
[[ "$(sql "select count(*) from p24_settlements where order_id = $ORDER_ID and kind = 'settled'")" -eq 1 ]] || fail "settlement"
[[ "$(sql "select status from orders where id = $ORDER_ID")" == processing ]] || fail "the paid order is not processing"
[[ "$(location "/przelewy24/return/$SESSION")" == *"/checkout/onepage/success" ]] || fail "the paid return does not confirm"
GROSZE=$(sql "select round(base_grand_total * 100)::bigint from orders where id = $ORDER_ID")
[[ "$AMOUNT" -eq "$GROSZE" ]] || fail "the payment amount $AMOUNT is not the order total $GROSZE"
REGISTERED=$(python3 -c 'import json,sys; print([json.loads(l)["body"]["amount"] for l in open(sys.argv[1]) if json.loads(l)["path"] == "/api/v1/transaction/register"][0])' "$LOGS/operator.jsonl")
[[ "$REGISTERED" -eq "$GROSZE" ]] || fail "the operator was asked for $REGISTERED, not $GROSZE"
VERIFIED=$(python3 -c 'import json,sys; print(sorted({json.loads(l)["body"]["amount"] for l in open(sys.argv[1]) if json.loads(l)["path"] == "/api/v1/transaction/verify"}))' "$LOGS/operator.jsonl")
[[ "$VERIFIED" == "[$GROSZE]" ]] || fail "verify carried $VERIFIED"
[[ "$(sql "select round(amount * 100)::bigint from order_transactions where order_id = $ORDER_ID")" -eq "$GROSZE" ]] \
    || fail "the transaction amount is not the order total"

REPEAT=$(curl -s -w ' %{http_code}' -H "Content-Type: application/json" -d "$NOTIFICATION" "$URL/przelewy24/status")
echo "repeated notification after settlement: $REPEAT"
[[ "$REPEAT" == '{"status":"duplicate"} 200' ]] || fail "the repeated notification was not taken as a duplicate"
[[ "$(sql "select count(*) from order_transactions where order_id = $ORDER_ID")" -eq 1 ]] || fail "the repeat added a transaction"
[[ "$(sql "select count(*) from invoices where order_id = $ORDER_ID")" -eq 1 ]] || fail "the repeat added an invoice"
[[ "$(sql "select status from orders where id = $ORDER_ID")" == processing ]] || fail "the repeat changed the order"
[[ "$(sql "select base_grand_total_invoiced = base_grand_total from orders where id = $ORDER_ID")" == t ]] || fail "the order is not fully invoiced"

BAD=$(sed 's/"sign": "[0-9a-f]*"/"sign": "00"/' <<<"$NOTIFICATION")
[[ "$(curl -s -o /dev/null -w '%{http_code}' -H "Content-Type: application/json" -d "$BAD" "$URL/przelewy24/status")" == 400 ]] \
    || fail "a forged notification was not refused"

EVIDENCE=$(sql "select o.increment_id, p.id, p.session_id, p.amount, t.id, t.transaction_id, t.amount, t.invoice_id, i.state, o.status
    from orders o join p24_payments p on p.order_id = o.id join order_transactions t on t.order_id = o.id
    join invoices i on i.id = t.invoice_id where o.id = $ORDER_ID")
echo "evidence: order|payment|session|grosze|transaction|p24 order|amount|invoice|invoice state|status = $EVIDENCE"
grep -q "przelewy24: order placed" "$LOGS/serve-on.log" && ! grep -qE "$CRC|$API_KEY" "$LOGS/serve-on.log" \
    || fail "the log does not tie the attempt to the order, or shows a secret"
kill "$SERVER"
wait "$SERVER" 2>/dev/null || true

step "switched off: nothing offered, nothing placed"
serve off
cart_ready
BEFORE=$(sql "select count(*) from orders")
[[ "$(select_przelewy24)" == 403 ]] || fail "checkout let the customer select the switched-off method"
[[ "$(location /przelewy24/redirect)" == *"/checkout/onepage"* ]] || fail "the switched-off method did not send back to checkout"
[[ "$(sql "select count(*) from orders")" -eq "$BEFORE" ]] || fail "the switched-off method placed an order"
! grep -q '"przelewy24"' "$LOGS/methods-$CART_ID.json" || fail "the switched-off method is listed"

echo "install check passed: order $(cut -d'|' -f1 <<<"$EVIDENCE") settled once ($AMOUNT grosze), method off by default"
