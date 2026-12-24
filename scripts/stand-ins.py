#!/usr/bin/env python3
"""Stands in for the outside world in scripts/check-https.sh and scripts/made-up-home.sh: the DNS host (Cloudflare's
API), public DNS over HTTPS, the page that tells visitors their address, the way to the test certificate authority,
and a DNS server. Only for a network without a way out, where this machine has the address 1.1.1.1."""

import http.client
import itertools
import json
import os
import socketserver
import ssl
import struct
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import ip_address
from urllib.parse import parse_qs, urlsplit

FOLDER, TOKEN, ZONE = sys.argv[1:]
CERTIFICATE_AUTHORITY = ("127.0.0.1", 14000)
KINDS = {"A": 1, "CNAME": 5, "TXT": 16, "AAAA": 28}

lock = threading.Lock()
records = {}  # Each by its ID, in the form of Cloudflare's API.
ids = itertools.count(1)


def at(name, kind):
    with lock:
        return [r for r in records.values() if r["name"] == name.lower() and r["type"] == kind]


class Https(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def handle_one_request(self):
        try:
            super().handle_one_request()
        except (ConnectionError, ssl.SSLError):
            self.close_connection = True

    def do(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        host = self.headers["host"]
        if host == "api.cloudflare.com":
            self.dns_host(body)
        elif host == "1.1.1.1" and self.path == "/cdn-cgi/trace":
            self.reply(200, "text/plain", f"fl=1\nip={self.client_address[0]}\n".encode())
        elif host == "1.1.1.1":
            self.public_dns()
        elif host == "acme-v02.api.letsencrypt.org":
            self.certificate_authority(body)
        else:
            self.answer(404, {})

    do_GET = do_HEAD = do_POST = do_DELETE = do

    def answer(self, status, body):
        self.reply(status, "application/json", json.dumps(body).encode())

    def reply(self, status, kind, text):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)

    def dns_host(self, body):
        def refuse(status, code, message):
            errors = [{"code": code, "message": message}]
            self.answer(status, {"success": False, "errors": errors, "result": None})

        def ok(result):
            self.answer(200, {"success": True, "errors": [], "result": result})

        said = self.headers.get("authorization", "")
        if said != f"Bearer {TOKEN}":
            # Repeats the token, which must not get any further.
            return refuse(403, 9109, f"Invalid access token {said}")
        address = urlsplit(self.path)
        asked = {key: value[0] for key, value in parse_qs(address.query).items()}
        parts = address.path.split("/")[3:]  # Without `client/v4`.
        if parts == ["zones"]:
            return ok([{"id": "zone", "name": ZONE}] if asked["name"] == ZONE else [])
        if self.command == "GET":
            return ok(at(asked["name"], asked["type"]))
        if self.command == "POST":
            new = json.loads(body)
            if new.get("proxied") is not False:
                return refuse(400, 1, "only a record that isn't proxied belongs here")
            if os.path.exists(f"{FOLDER}/say-no-with-200"):
                return refuse(200, 1, "no")
            with lock:
                if any(all(r[key] == new[key] for key in ("name", "type", "content")) for r in records.values()):
                    return refuse(400, 81058, "An identical record already exists.")
                new["id"] = str(next(ids))
                records[new["id"]] = new
            # Whoever sends it again gets the answer above.
            if os.path.exists(f"{FOLDER}/fail-after-work"):
                return refuse(503, 1, "busy")
            return ok(new)
        with lock:
            gone = records.pop(parts[-1], None)
        return ok({"id": gone["id"]}) if gone else refuse(404, 81044, "Record does not exist.")

    def public_dns(self):
        asked = parse_qs(urlsplit(self.path).query)
        name, kind = asked["name"][0], asked["type"][0]
        found = [{"name": name, "type": KINDS[kind], "data": r["content"]} for r in at(name, kind)]
        self.answer(200, {"Status": 0, "Answer": found} if found else {"Status": 3})

    def certificate_authority(self, body):
        """The same requests, but Pebble has its directory at another address."""
        onward = http.client.HTTPSConnection(
            *CERTIFICATE_AUTHORITY, context=ssl._create_unverified_context(), timeout=30
        )
        path = "/dir" if self.path == "/directory" else self.path
        onward.request(self.command, path, body, dict(self.headers))
        answer = onward.getresponse()
        text = answer.read()
        self.send_response(answer.status)
        for name, value in answer.getheaders():
            if name.lower() not in ("connection", "content-length", "transfer-encoding"):
                self.send_header(name, value)
        self.send_header("content-length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)
        onward.close()

    def log_message(self, form, *what):
        print(self.headers.get("host") if hasattr(self, "headers") else "?", form % what, flush=True)


def dns_answer(packet):
    """From the records above. Like a router that blocks names that lead home while there is a file
    `hide-names`."""
    labels, end = [], 12
    while length := packet[end]:
        labels.append(packet[end + 1 : end + 1 + length].decode())
        end += length + 1
    asked = struct.unpack("!H", packet[end + 1 : end + 3])[0]
    kind = next((kind for kind, number in KINDS.items() if number == asked), None)
    found = [r["content"] for r in at(".".join(labels), kind)]
    if kind in ("A", "AAAA") and os.path.exists(f"{FOLDER}/hide-names"):
        found = []
    answers = []
    for content in found:
        if kind == "TXT":
            text = content.strip('"').encode()
            data = bytes([len(text)]) + text
        elif kind in ("A", "AAAA"):
            data = ip_address(content).packed
        else:
            continue
        answers.append(b"\xc0\x0c" + struct.pack("!HHIH", asked, 1, 0, len(data)) + data)
    head = packet[:2] + struct.pack("!HHHHH", 0x8580, 1, len(answers), 0, 0)
    return head + packet[12 : end + 5] + b"".join(answers)


class DnsOverUdp(socketserver.BaseRequestHandler):
    def handle(self):
        packet, socket = self.request
        socket.sendto(dns_answer(packet), self.client_address)


class DnsOverTcp(socketserver.StreamRequestHandler):
    """Pebble asks this way."""

    def handle(self):
        while length := self.rfile.read(2):
            answer = dns_answer(self.rfile.read(int.from_bytes(length)))
            self.wfile.write(len(answer).to_bytes(2) + answer)


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, *_):
        """Whoever goes away in the middle is no fault."""


tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain(f"{FOLDER}/stand-ins.pem", f"{FOLDER}/stand-ins.key")
https = Server(("", 443), Https)
https.socket = tls.wrap_socket(https.socket, server_side=True, do_handshake_on_connect=False)
# One for each address: an answer has to come from the one that was asked.
for address in ("127.0.0.1", "1.1.1.1"):
    for server in (
        socketserver.ThreadingUDPServer((address, 53), DnsOverUdp),
        socketserver.ThreadingTCPServer((address, 53), DnsOverTcp),
    ):
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
print("ready", flush=True)
https.serve_forever()
