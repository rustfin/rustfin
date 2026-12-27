#!/usr/bin/env python3
"""Stands in front of miniupnpd's UPnP service in scripts/made-up-home.sh, and answers the way some routers do. The
file `odd` in the folder says how: `slow <seconds>` before it opens a port, `garbage` or `cut` after it did,
`forever`, which knows no openings with an end, or `secretive`, which doesn't show its list of open ports. `week` and
`endless` say yes to an hour and open it for that long, `lasts <seconds>` too. `keeps` closes nothing."""

import http.client
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

FOLDER = sys.argv[1]
HERE, ROUTER = 5001, ("10.77.0.1", 5000)


def no(number, why):
    return f"""<e><Body><Fault><detail><UPnPError><errorCode>{number}</errorCode>
<errorDescription>{why}</errorDescription></UPnPError></detail></Fault></Body></e>""".encode()


class Upnp(BaseHTTPRequestHandler):
    def do(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        with open(f"{FOLDER}/odd") as file:
            odd = file.read().split()
        action = self.headers.get("soapaction", "")
        if "GetGenericPortMappingEntry" in action and "secretive" in odd:
            return self.answer(500, no(606, "Action not authorized"))
        if "DeletePortMapping" in action and "keeps" in odd:
            return self.answer(500, no(606, "Action not authorized"))
        is_endless = "GetGenericPortMappingEntry" in action and "endless" in odd
        if "AddPortMapping" not in action:
            odd = []
        if "forever" in odd and b"<NewLeaseDuration>0<" not in body:
            return self.answer(500, no(725, "OnlyPermanentLeasesSupported"))
        if "slow" in odd:
            time.sleep(float(odd[odd.index("slow") + 1]))
        if "week" in odd or "endless" in odd:
            # For miniupnpd that is a week, the longest that UPnP knows.
            body = re.sub(b"<NewLeaseDuration>.*?<", b"<NewLeaseDuration>0<", body)
        if "lasts" in odd:
            seconds = odd[odd.index("lasts") + 1].encode()
            body = re.sub(b"<NewLeaseDuration>.*?<", b"<NewLeaseDuration>" + seconds + b"<", body)
        onward = http.client.HTTPConnection(*ROUTER)
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("connection", "content-length")}
        onward.request(self.command, self.path, body, headers)
        answer = onward.getresponse()
        text = answer.read()
        if is_endless:
            text = re.sub(b"(<NewLeaseDuration[^>]*>).*?<", rb"\g<1>0<", text)
        if "cut" in odd:
            return
        self.answer(answer.status, b"<html>busy</html>" if "garbage" in odd else text)

    do_GET = do_POST = do

    def answer(self, status, text):
        self.send_response(status)
        self.send_header("content-length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)

    def log_message(self, *_):
        """Nobody reads it."""


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, *_):
        """Whoever doesn't wait for the answer is no fault."""


Server(("", HERE), Upnp).serve_forever()
