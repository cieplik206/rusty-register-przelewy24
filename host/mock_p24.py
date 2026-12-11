#!/usr/bin/env python3
"""A local stand-in of the Przelewy24 REST API for the install check.

It answers register, verify, transaction/by/sessionId, refund, refund/by/orderId and testAccess
the way the documentation (1.0.18) describes, checks basic authentication and the checksums of
register and verify, verifies only a session it registered with the same amount and currency,
and appends every request to a JSON-lines log. It holds no real data and
reaches nothing outside this machine.

    mock_p24.py PORT LOG POS_ID API_KEY CRC
"""

import base64
import hashlib
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, LOG, POS_ID, API_KEY, CRC = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
TOKENS = {}


def sign(fields):
    text = json.dumps(fields, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha384(text.encode()).hexdigest()


class Operator(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length) or b"null") if length else None
        with open(LOG, "a", encoding="utf-8") as log:
            log.write(json.dumps({"method": self.command, "path": self.path, "body": body}) + "\n")

        expected = "Basic " + base64.b64encode(f"{POS_ID}:{API_KEY}".encode()).decode()
        if self.headers.get("Authorization") != expected:
            return self.answer(401, {"error": "Incorrect authentication", "code": 401})

        path = self.path
        if self.command == "POST" and path == "/api/v1/transaction/register":
            fields = {k: body[k] for k in ("sessionId", "merchantId", "amount", "currency")}
            if body.get("sign") != sign({**fields, "crc": CRC}):
                return self.answer(400, {"error": "Incorrect CRC value", "code": 400})
            token = "MOCK" + hashlib.sha1(body["sessionId"].encode()).hexdigest()[:20].upper()
            TOKENS[body["sessionId"]] = body
            return self.answer(200, {"data": {"token": token}, "responseCode": 0})
        if self.command == "PUT" and path == "/api/v1/transaction/verify":
            fields = {k: body[k] for k in ("sessionId", "orderId", "amount", "currency")}
            if body.get("sign") != sign({**fields, "crc": CRC}):
                return self.answer(400, {"error": "Incorrect CRC value", "code": 400})
            registered = TOKENS.get(body["sessionId"])
            if not registered or registered["amount"] != body["amount"] or registered["currency"] != body["currency"]:
                return self.answer(400, {"error": "Transaction not registered with this amount", "code": 400})
            return self.answer(200, {"data": {"status": "success"}, "responseCode": 0})
        if self.command == "GET" and path.startswith("/api/v1/transaction/by/sessionId/"):
            return self.answer(404, {"error": "Transaction not found", "code": 404})
        if self.command == "POST" and path == "/api/v1/transaction/refund":
            return self.answer(201, {"data": [{**body["refunds"][0], "status": True, "message": "success"}], "responseCode": 0})
        if self.command == "GET" and path.startswith("/api/v1/refund/by/orderId/"):
            return self.answer(404, {"error": "Not found", "code": 404})
        if self.command == "GET" and path == "/api/v1/testAccess":
            return self.answer(200, {"data": True, "error": ""})
        return self.answer(404, {"error": "Not found", "code": 404})

    do_GET = do_POST = do_PUT = handle_any


ThreadingHTTPServer(("127.0.0.1", PORT), Operator).serve_forever()
