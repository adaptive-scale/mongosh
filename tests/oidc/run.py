#!/usr/bin/env python3
"""Sign in with OpenID Connect to a MongoDB Enterprise server in Docker.

Usage: python3 tests/oidc/run.py SHELL [--container NAME]

The provider, the browser and the server only listen on the loopback address.
"""

import argparse
import json
import os
from pathlib import Path
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from deployment import ENTERPRISE_IMAGE, LOOPBACK, free_ports, remove  # noqa: E402
from provider import AUDIENCE, DEVICE_GRANT, Provider  # noqa: E402

# The server listens here as well. No shell trusts it with a token by default.
UNTRUSTED = "127.0.0.2"
WHO = "print(db.runCommand({ connectionStatus: 1 }).authInfo.authenticatedUsers.map(({ user }) => user).join())"
HINT = "Consider specifying --oidcFlows=auth-code,device-auth"


def make_certificates(directory):
    """Write ca.pem, and server.pem for localhost with its key."""
    def request(name, *options):
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", f"/CN={name}",
                        *options], cwd=directory, check=True, capture_output=True)

    request("test", "-addext", "keyUsage=critical,keyCertSign", "-keyout", "ca.key", "-out", "ca.pem")
    request("localhost", "-CA", "ca.pem", "-CAkey", "ca.key", "-addext", "basicConstraints=critical,CA:FALSE",
            "-addext", "subjectAltName=DNS:localhost", "-keyout", "server.key", "-out", "server.crt")
    server = directory / "server.pem"
    server.write_text((directory / "server.key").read_text() + (directory / "server.crt").read_text())
    # The server in the container is another user. This key has no other use.
    server.chmod(0o644)


def start_server(name, port, certificates, provider):
    """Unlike the other deployments, this needs the host's network to reach the provider."""
    settings = [{"issuer": provider.issuer, "clientId": "shell", "requestScopes": ["groups"], "audience": AUDIENCE,
                 "authorizationClaim": "groups", "authNamePrefix": "test"}]
    parameters = {"authenticationMechanisms": "SCRAM-SHA-256,MONGODB-OIDC", "oidcIdentityProviders": json.dumps(settings),
                  "JWKSMinimumQuiescePeriodSecs": 0,
                  # Allows providers without HTTPS.
                  "enableTestCommands": 1}
    subprocess.run(
        ["docker", "run", "-d", "--name", name, "--network", "host", "-v", f"{certificates}:/tls:ro",
         "--entrypoint", "mongod", ENTERPRISE_IMAGE, "--bind_ip", f"{LOOPBACK},{UNTRUSTED}", "--port", str(port),
         "--auth", "--dbpath", "/data/db", "--tlsMode", "allowTLS", "--tlsCertificateKeyFile", "/tls/server.pem",
         "--tlsCAFile", "/tls/ca.pem", "--tlsAllowConnectionsWithoutCertificates",
         *(part for key, value in parameters.items() for part in ("--setParameter", f"{key}={value}"))],
        check=True, stdout=subprocess.DEVNULL)
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            socket.create_connection((LOOPBACK, port), 1).close()
            return
        except OSError:
            time.sleep(0.1)
    logs = subprocess.run(["docker", "logs", "--tail", "20", name], capture_output=True, text=True, check=False)
    raise RuntimeError(f"the server did not start: {logs.stdout}{logs.stderr}")


class SignIn(unittest.TestCase):
    shell = None
    container = None

    @classmethod
    def setUpClass(cls):
        scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(scratch.cleanup)
        cls.directory = Path(scratch.name)
        cls.directory.chmod(0o755)
        cls.certificates = cls.directory / "certificates"
        cls.certificates.mkdir()
        make_certificates(cls.certificates)
        cls.authority = cls.certificates / "ca.pem"
        cls.provider, cls.port = cls.start(cls.container)

    @classmethod
    def start(cls, container, certificate=None):
        """Start a provider, and a server that uses it."""
        provider = Provider(cls.directory, certificate)
        cls.addClassCleanup(provider.close)
        [port] = free_ports(1, {LOOPBACK, UNTRUSTED})
        cls.addClassCleanup(remove, container)
        start_server(container, port, cls.certificates, provider)
        return provider, port

    def setUp(self):
        self.provider.reset()
        self.home = Path(tempfile.mkdtemp(dir=self.directory))
        self.page = self.home / "page.html"
        browser = Path(__file__).with_name("browser.py")
        self.browser = shlex.join([sys.executable, str(browser), str(self.authority), str(self.page)])
        self.flow = [f"--browser={self.browser}", "--oidcRedirectUri=http://localhost:0/redirect"]

    def command(self, *options, script=WHO, host="localhost", port=None):
        return [self.shell, f"mongodb://{host}:{port or self.port}/", "--quiet", "--authenticationMechanism=MONGODB-OIDC",
                *options, "--eval", script]

    def environment(self):
        return {**os.environ, "HOME": str(self.home)}

    def run_shell(self, *options, **arguments):
        return subprocess.run(self.command(*options, **arguments), capture_output=True, text=True, timeout=40, check=False,
                              env=self.environment(), stdin=subprocess.DEVNULL)

    def signed_in(self, *options, output="test/testuser\n", **arguments):
        result = self.run_shell(*options, **arguments)
        self.assertEqual((result.stdout, result.stderr, result.returncode), (output, "", 0))
        self.assertEqual(self.provider.problems, [])

    def fails(self, message, *options, **arguments):
        result = self.run_shell(*options, **arguments)
        self.assertIn(message, result.stderr)
        self.assertEqual(result.returncode, 1)
        return result

    def test_browser(self):
        self.signed_in(*self.flow)
        self.assertIn("You are signed in", self.page.read_text())
        self.assertEqual(self.provider.requests["authorization_code"], 1)

    def test_username(self):
        self.signed_in(*self.flow, "--username=testuser")
        self.fails("MongoServerError: Authentication failed.", *self.flow, "--username=other")

    def test_connections_share_the_tokens(self):
        self.signed_in(*self.flow, script=f"db = new Mongo(db.getMongo()._uri).getDB('test'); {WHO}")
        self.assertEqual(self.provider.requests["/authorize"], 1)

    def test_expired_tokens(self):
        wait = f"db.adminCommand({{ listDatabases: 1 }}); sleep(6000); db.adminCommand({{ listDatabases: 1 }}); {WHO}"
        for refresh in (True, False):
            with self.subTest(refresh=refresh):
                self.provider.reset(lifetime=5, refresh=refresh)
                self.signed_in(*self.flow, script=wait)
                self.assertEqual(self.provider.requests["/authorize"], 1 if refresh else 2)
                self.assertEqual(self.provider.requests["refresh_token"], 1 if refresh else 0)

    def test_provider_with_a_private_authority(self):
        provider, port = self.start(f"{self.container}-https", self.certificates / "server.pem")
        # The server does not trust this provider's certificate, so only the shell's part can work.
        self.fails("MongoServerError: Authentication failed.", *self.flow, "--tls", f"--tlsCAFile={self.authority}",
                   port=port)
        self.assertEqual(provider.requests["authorization_code"], 1)
        self.fails("Unable to fetch issuer metadata", *self.flow, port=port)

    def test_device(self):
        prompt = (f"\nVisit the following URL to complete authentication: {self.provider.issuer}/activate\n"
                  "Enter the following code on that page: ABCD-1234\nWaiting...\n")
        self.signed_in("--oidcFlows=device-auth", output=prompt + "test/testuser\n")
        self.assertEqual(self.provider.requests[DEVICE_GRANT], 2)
        self.provider.reset()
        self.signed_in("--oidcFlows=auth-code,device-auth", "--browser=exit 3;", output=prompt + "test/testuser\n")

    def test_browser_problems(self):
        self.assertIn(HINT, self.fails("Opening browser failed with exit code 3", "--browser=exit 3;").stderr)
        self.fails(HINT, "--no-browser")
        self.fails("Cannot handle listening on non-HTTP URL", self.flow[0], "--oidcRedirectUri=https://localhost/")

    def test_refusal(self):
        self.provider.reset(deny="access_denied")
        self.fails("Error: access_denied: The user <b>said</b> no", *self.flow)
        self.assertIn("&lt;b&gt;said", self.page.read_text())

    def test_id_token(self):
        self.provider.reset(id_claims={"aud": "other"})
        self.fails('unexpected ID Token "aud" claim value', *self.flow)
        self.provider.reset(id_claims={"nonce": "other"})
        self.fails('unexpected ID Token "nonce" claim value', *self.flow)
        self.provider.reset()
        self.signed_in(*self.flow, "--oidcNoNonce")
        # The server expects the audience of an access token.
        self.fails("MongoServerError: Authentication failed.", *self.flow, "--oidcIdTokenAsAccessToken")

    def test_trusted_endpoints(self):
        self.fails("not a trusted endpoint", *self.flow, host=UNTRUSTED)
        self.assertEqual(self.provider.requests["/authorize"], 0)
        self.signed_in(*self.flow, "--oidcTrustedEndpoint", host=UNTRUSTED)

    def test_settings(self):
        settings = {"browser": self.browser, "oidcRedirectURI": "http://localhost:0/", "oidcTrustedEndpoints": [UNTRUSTED]}
        script = "".join(f"config.set({json.dumps(name)}, {json.dumps(value)});" for name, value in settings.items())
        subprocess.run([self.shell, "--nodb", "--quiet", "--eval", script], check=True, capture_output=True,
                       env=self.environment(), stdin=subprocess.DEVNULL)
        self.signed_in(host=UNTRUSTED)

    def test_token_dump_and_log(self):
        def tokens(mode):
            text = self.run_shell(*self.flow, f"--oidcDumpTokens={mode}").stdout
            return json.loads(text.split("DUMP -----\n")[1].split("\n-----")[0])["tokens"]

        self.assertEqual(set(tokens("redacted")["accessToken"]), {"header", "payload"})
        secret = tokens("include-secrets")
        self.assertEqual(set(secret), {"accessToken", "idToken", "refreshToken"})
        logs = "".join(path.read_text() for path in self.home.rglob("*_log"))
        self.assertIn('"c":"OIDC-PLUGIN"', logs)
        for value in (secret["refreshToken"], secret["accessToken"]["signature"], "code="):
            self.assertNotIn(value, logs)

    def test_interrupt(self):
        shell = subprocess.Popen(self.command("--browser=true", "--oidcRedirectUri=http://localhost:0/"),
                                 env=self.environment(), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE)
        time.sleep(2)
        started = time.monotonic()
        shell.send_signal(signal.SIGINT)
        shell.communicate(timeout=20)
        self.assertLess(time.monotonic() - started, 5)
        self.assertNotEqual(shell.returncode, 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shell", type=Path)
    parser.add_argument("--container", default=f"mongo-sh-oidc-{os.getpid()}")
    args, rest = parser.parse_known_args()
    SignIn.shell, SignIn.container = str(args.shell.resolve()), args.container
    unittest.main(argv=[sys.argv[0], *rest])


if __name__ == "__main__":
    main()
