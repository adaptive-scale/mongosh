"""An OpenID Connect provider on the loopback address that signs in "testuser".

It implements the endpoints that a shell and a server use, checks what a real
provider would check, and counts the requests for the tests.
"""

import base64
from collections import Counter
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import ssl
import subprocess
import threading
import time
from urllib.parse import parse_qs, urlencode, urlsplit

AUDIENCE = "resource-server"
DEVICE_GRANT = "urn:ietf:params:oauth:grant-type:device_code"


def encode(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


class Provider:
    def __init__(self, directory, certificate=None):
        """Serve HTTPS if there is a file with a certificate and its key."""
        self.key = Path(directory) / f"provider-{'https' if certificate else 'http'}.pem"
        subprocess.run(["openssl", "genrsa", "-out", self.key, "2048"], check=True, capture_output=True)
        modulus = subprocess.run(["openssl", "rsa", "-in", self.key, "-noout", "-modulus"],
                                 check=True, capture_output=True, text=True).stdout.strip().split("=")[1]
        self.jwk = {"kty": "RSA", "alg": "RS256", "use": "sig", "kid": "key", "e": "AQAB",
                    "n": encode(bytes.fromhex(modulus))}
        self.lock = threading.Lock()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), self.handler())
        self.issuer = f"{'https' if certificate else 'http'}://localhost:{self.server.server_port}"
        if certificate:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(certificate)
            self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        self.reset()
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def reset(self, **behavior):
        """Forget all grants, and change how the provider behaves until the next reset."""
        self.requests = Counter()
        self.problems = []
        self.grants = {}
        self.behavior = {"user": "testuser", "lifetime": 3600, "refresh": True, "id_claims": {}, "deny": None, "pending": 1,
                         "scopes": None, **behavior}

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def sign(self, claims):
        head = encode(json.dumps({"alg": "RS256", "typ": "JWT", "kid": "key"}).encode())
        text = f"{head}.{encode(json.dumps(claims).encode())}"
        signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", self.key],
                                   input=text.encode(), check=True, capture_output=True).stdout
        return f"{text}.{encode(signature)}"

    def metadata(self):
        document = {
            "issuer": self.issuer,
            "authorization_endpoint": f"{self.issuer}/authorize",
            "token_endpoint": f"{self.issuer}/token",
            "device_authorization_endpoint": f"{self.issuer}/device",
            "jwks_uri": f"{self.issuer}/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        }
        if self.behavior["scopes"] is not None:
            document["scopes_supported"] = self.behavior["scopes"]
        return document

    def tokens(self, client, nonce):
        now = int(time.time())
        behavior = self.behavior
        common = {"iss": self.issuer, "sub": behavior["user"], "iat": now, "exp": now + behavior["lifetime"],
                  "groups": [f"{client}-group"]}
        identity = {**common, "aud": client, **({"nonce": nonce} if nonce else {}), **behavior["id_claims"]}
        reply = {"access_token": self.sign({**common, "aud": AUDIENCE, "jti": secrets.token_hex(8)}),
                 "id_token": self.sign(identity), "token_type": "Bearer", "expires_in": behavior["lifetime"]}
        if behavior["refresh"]:
            reply["refresh_token"] = secrets.token_hex(16)
            self.grants[reply["refresh_token"]] = {"client": client, "nonce": None}
        return reply

    def authorize(self, query):
        """The user signs in at once, so this leads straight back to the shell."""
        for name in ("client_id", "redirect_uri", "scope", "state", "code_challenge"):
            if name not in query:
                self.problems.append(f"authorize: no {name}")
        if query.get("response_type") != "code" or query.get("code_challenge_method") != "S256":
            self.problems.append("authorize: wrong response type or PKCE method")
        if self.behavior["deny"]:
            answer = {"error": self.behavior["deny"], "error_description": "The user <b>said</b> no", "state": query["state"]}
        else:
            code = secrets.token_hex(16)
            self.grants[code] = {"client": query["client_id"], "nonce": query.get("nonce"), "uri": query["redirect_uri"],
                                 "challenge": query["code_challenge"], "scope": query["scope"]}
            answer = {"code": code, "state": query["state"], "iss": self.issuer}
        return f"{query['redirect_uri']}?{urlencode(answer)}"

    def token(self, form):
        kind = form.get("grant_type")
        self.requests[kind] += 1
        if kind == "authorization_code":
            grant = self.grants.pop(form.get("code"), None)
            if not grant or grant["client"] != form.get("client_id") or grant["uri"] != form.get("redirect_uri"):
                return 400, {"error": "invalid_grant", "error_description": "Unknown code"}
            if encode(hashlib.sha256(form.get("code_verifier", "").encode()).digest()) != grant["challenge"]:
                return 400, {"error": "invalid_grant", "error_description": "Wrong code verifier"}
        elif kind == "refresh_token":
            grant = self.grants.pop(form.get("refresh_token"), None)
            if not grant:
                return 400, {"error": "invalid_grant"}
        elif kind == DEVICE_GRANT:
            if self.requests[kind] <= self.behavior["pending"]:
                return 400, {"error": "authorization_pending"}
            grant = {"client": form["client_id"], "nonce": None}
        else:
            return 400, {"error": "unsupported_grant_type"}
        return 200, self.tokens(grant["client"], grant["nonce"])

    def handler(provider):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def answer(self, status, document, **headers):
                body = json.dumps(document).encode()
                self.send_response(status)
                for name, value in {"Content-Type": "application/json", "Content-Length": len(body), **headers}.items():
                    self.send_header(name, str(value))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                url = urlsplit(self.path)
                with provider.lock:
                    provider.requests[url.path] += 1
                    if url.path == "/.well-known/openid-configuration":
                        self.answer(200, provider.metadata())
                    elif url.path == "/jwks":
                        self.answer(200, {"keys": [provider.jwk]})
                    elif url.path == "/authorize":
                        query = {name: values[0] for name, values in parse_qs(url.query).items()}
                        self.answer(302, {}, Location=provider.authorize(query))
                    else:
                        self.answer(404, {})

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
                form = {name: values[0] for name, values in parse_qs(body).items()}
                with provider.lock:
                    provider.requests[self.path] += 1
                    if self.path == "/token":
                        self.answer(*provider.token(form))
                    elif self.path == "/device":
                        self.answer(200, {"device_code": secrets.token_hex(8), "user_code": "ABCD-1234", "expires_in": 600,
                                          "verification_uri": f"{provider.issuer}/activate", "interval": 1})
                    else:
                        self.answer(404, {})
        return Handler
