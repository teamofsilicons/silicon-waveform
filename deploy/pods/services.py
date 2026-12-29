#!/usr/bin/env python3
"""Stand-ins for Silicon Accounts, Silicon Briefcase, a speech provider and the mail service. Only for two-copies.sh.

Accounts (plain http, port 9589) knows any account whose uuid is `U` or `S` and a number: `U7` is the Carbon `c:user-7`, and
`S7` its Silicon `si:bot-7`. It names another address for its pages, as the real one does. Its signing key is made when it
starts, so its tokens are worth nothing anywhere else. Briefcase (port 9600) is
scripts/dev_briefcase_stub.py. The mail service (https, port 9443) keeps what it gets; the certificate that copies have
to trust for it is written to /certs/ca.pem. The speech provider (port 9700) answers as Gemini does, and speaks as OpenAI's
Realtime API does.

What a test asks (Accounts' port):
  GET  /_test/token?uuid=U7       a sign-in token for Waveform (&aud= names another app, &age= makes it old)
  GET  /_test/proof?uuid=U7       a proof that lets the app `interface` make speech for the account (&app= and &scopes=
                                  name others)
  GET  /_test/counts              how often each of the other addresses was called
  GET  /_test/mails               the mails so far
  GET  /_test/provider            how often the provider spoke and wrote, and which recordings it still has
  POST /_test/ended {"token": ..} this access token's sign-in ended
  POST /_test/slow {"seconds": 1} how long proofs and mails take from now on ("provider" sets that of the provider)
"""

import base64
import collections
import hashlib
import json
import math
import os
import re
import ssl
import struct
import subprocess
import sys
import threading
import time
import urllib.parse
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, "/")
import dev_briefcase_stub as briefcase

BACKEND = "http://accounts.localhost:9589"
ISSUER = "http://pages.localhost:9589"  # also the pages' address, as with the real one
BRIEFCASE = "http://briefcase.localhost:9600"
FAR = "2099-01-01T00:00:00.000Z"
SPEECH_SCOPES = ["waveform.tts", "waveform.stt"]

lock = threading.Lock()
counts = collections.Counter()
mails = []
proofs = {}  # proof token: what verifying it answers
ended = set()  # access tokens whose sign-in ended
slow = {"seconds": 0.0, "provider": 0.0}
provider = {"spoken": 0, "written": 0, "uploaded": 0, "files": []}


def openssl(*arguments):
    return subprocess.run(["openssl", *arguments], check=True, capture_output=True).stdout


def b64(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def make_keys():
    openssl("genpkey", "-algorithm", "ed25519", "-out", "/tmp/token.key")
    # A certificate authority for this run, and the mail service's certificate from it.
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=two copies test",
            "-keyout", "/tmp/ca.key", "-out", "/certs/ca.pem")
    openssl("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=mail.localhost",
            "-keyout", "/tmp/mail.key", "-out", "/tmp/mail.csr")
    with open("/tmp/mail.ext", "w", encoding="utf-8") as extensions:
        extensions.write("subjectAltName=DNS:mail.localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", "-in", "/tmp/mail.csr", "-CA", "/certs/ca.pem", "-CAkey", "/tmp/ca.key", "-CAcreateserial",
            "-days", "2", "-extfile", "/tmp/mail.ext", "-out", "/tmp/mail.pem")
    os.chmod("/certs/ca.pem", 0o644)
    return b64(openssl("pkey", "-in", "/tmp/token.key", "-pubout", "-outform", "DER")[-32:])


def account(name):
    """The account with this uuid, or None."""
    kind, number = name[:1], name[1:]
    if kind not in ("U", "S") or not number.isdigit():
        return None
    person = {"uuid": f"U{number}", "id": f"c:user-{number}"}
    who = person if kind == "U" else {"uuid": name, "id": f"si:bot-{number}"}
    # A photo link from before photos moved to the backend's address.
    return {**who, "kind": "carbon" if kind == "U" else "silicon", "display_name": f"Account {name}",
            "pfp_url": f"{ISSUER}/v1/photos/{name}?v=3", "status": "active", "custodian": None if kind == "U" else person}


def token(name, aud="waveform", age="0"):
    now = int(time.time()) - int(age)
    claims = {"iss": ISSUER, "sub": name, "aud": aud, "exp": now + 3600, "iat": now, "nbf": now,
              "jti": str(uuid.uuid4()), "kind": account(name)["kind"], "id": account(name)["id"], "mid": f"waveform:{name}",
              "fid": str(uuid.uuid4()), "scope": "profile"}
    head = b64(json.dumps({"alg": "EdDSA", "typ": "JWT", "kid": "test"}).encode())
    signed = f"{head}.{b64(json.dumps(claims).encode())}"
    path = f"/tmp/{uuid.uuid4()}"
    with open(path, "w", encoding="ascii") as file:
        file.write(signed)
    signature = openssl("pkeyutl", "-sign", "-inkey", "/tmp/token.key", "-rawin", "-in", path)
    os.unlink(path)
    return f"{signed}.{b64(signature)}"


def subject(access_token):
    """The account a sign-in token names (this stand-in made it, so it does not check it)."""
    claims = access_token.split(".")[1]
    return account(json.loads(base64.urlsafe_b64decode(claims + "=" * (-len(claims) % 4)))["sub"])


def issue(user, issuing, receiving, scopes):
    proof = "sap_" + uuid.uuid4().hex
    answer = {"valid": True, "proof_id": str(uuid.uuid4()), "kind": "user_verification", "expires_at": FAR,
              "issuing_app": {"app_id": issuing, "name": issuing}, "receiving_app": {"app_id": receiving, "name": receiving},
              "user": {"uuid": user["uuid"], "id": user["id"], "kind": user["kind"], "membership_id": f"{issuing}:{user['uuid']}"},
              "scopes": scopes}
    with lock:
        proofs[proof] = answer
    return proof, answer


class Json(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, body=None):
        raw = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def read(self):
        return self.rfile.read(int(self.headers.get("content-length") or 0))


class Accounts(Json):
    def do_GET(self):
        address = urllib.parse.urlsplit(self.path)
        path = urllib.parse.unquote(address.path)
        query = dict(urllib.parse.parse_qsl(address.query))
        if path == "/_test/token":
            return self.answer(200, {"token": token(query.pop("uuid"), **query)})
        if path == "/_test/proof":
            scopes = query["scopes"].split(",") if "scopes" in query else SPEECH_SCOPES
            return self.answer(200, {"proof": issue(account(query["uuid"]), query.get("app", "interface"), "waveform", scopes)[0]})
        if path == "/_test/counts":
            with lock:
                return self.answer(200, dict(counts))
        if path == "/_test/mails":
            with lock:
                return self.answer(200, mails)
        if path == "/_test/provider":
            with lock:
                return self.answer(200, provider)
        with lock:
            counts[f"GET {path}"] += 1
        if path == "/.well-known/openid-configuration":
            return self.answer(200, {"issuer": ISSUER, "authorization_endpoint": f"{ISSUER}/authorize",
                                     "token_endpoint": f"{BACKEND}/v1/oauth/token", "jwks_uri": f"{BACKEND}/.well-known/jwks.json"})
        if path == "/.well-known/jwks.json":
            return self.answer(200, {"keys": [{"kty": "OKP", "crv": "Ed25519", "x": PUBLIC, "kid": "test", "use": "sig", "alg": "EdDSA"}]})
        if path == "/v1/userinfo":
            user = subject(self.headers["authorization"].removeprefix("Bearer "))
            return self.answer(200, {**user, "version": 1, "membership_id": f"waveform:{user['uuid']}"})
        if path.startswith("/v1/accounts/by-id/"):
            handle = path.rsplit("/", 1)[1]
            found = account(handle.replace("c:user-", "U", 1).replace("si:bot-", "S", 1))
        else:
            found = account(path.rsplit("/", 1)[1]) if path.startswith("/v1/accounts/") else None
        if found:
            return self.answer(200, found)
        return self.answer(404, {"error": {"code": "account_not_found", "message": "No such account."}})

    def do_POST(self):
        raw, path = self.read(), self.path
        if path == "/_test/slow":
            slow.update(json.loads(raw))
            return self.answer(200, slow)
        if path == "/_test/ended":
            ended.add(json.loads(raw)["token"])
            return self.answer(200, {})
        with lock:
            counts[f"POST {path}"] += 1
        if path == "/v1/oauth/introspect":
            return self.answer(200, {"active": urllib.parse.parse_qs(raw.decode())["token"][0] not in ended})
        body = json.loads(raw or b"{}")
        if path == "/v1/proofs/user-verification":
            time.sleep(slow["seconds"])
            proof, made = issue(subject(body["subject_token"]), "waveform", body["receiving_app"], body["scopes"])
            return self.answer(201, {"proof_id": made["proof_id"], "kind": made["kind"], "proof_token": proof, "expires_at": FAR,
                                     "proof_refresh_token": "sapr_" + uuid.uuid4().hex, "refresh_expires_at": FAR,
                                     "issuing_app": "waveform", "receiving_app": body["receiving_app"],
                                     "user": made["user"], "scopes": made["scopes"]})
        if path == "/v1/proofs/verify":
            with lock:
                return self.answer(200, proofs.get(body["proof_token"], {"valid": False, "expires_at": None}))
        if path == "/v1/proofs/revoke":
            return self.answer(204)
        return self.answer(404, {"error": {"code": "not_found", "message": f"The stand-in has no {path}."}})


class Mail(Json):
    def do_POST(self):
        body = json.loads(self.read())
        time.sleep(slow["seconds"])
        with lock:
            mails.append(body)
        self.answer(200, {"ErrorCode": 0, "MessageID": str(uuid.uuid4())})


class Provider(Json):
    """Speaks a hum of two seconds (or as many as the text asks for: "5 seconds"), and writes the same sentence always."""

    second = b"".join(struct.pack("<h", int(9000 * math.sin(math.tau * 220 * n / 24000))) for n in range(24000))

    def do_POST(self):
        raw = self.read()
        if self.path == "/upload/v1beta/files":
            self.send_response(200)
            self.send_header("x-goog-upload-url", f"http://provider.localhost:9700/upload/{uuid.uuid4().hex}")
            self.send_header("content-length", "0")
            return self.end_headers()
        if self.path.startswith("/upload/"):
            name = "files/" + self.path.rsplit("/", 1)[1]
            with lock:
                provider["uploaded"] += 1
                provider["files"].append(name)
            return self.answer(200, {"file": {"name": name, "uri": f"http://provider.localhost:9700/v1beta/{name}",
                                              "mimeType": self.headers["content-type"], "state": "ACTIVE"}})
        body = json.loads(raw)
        asked = body["input"][0]
        speaks = asked["type"] == "user_input"
        if body.get("store") is not False or (speaks and body["response_format"].get("mime_type") != "audio/l16"):
            return self.answer(400, {"error": {"code": "invalid_request", "message": "Not a request Waveform may send."}})
        with lock:
            provider["spoken" if speaks else "written"] += 1
            provider["key"] = self.headers["x-goog-api-key"]
        time.sleep(slow["provider"])
        if speaks:
            seconds = int((re.search(r"(\d+) seconds", asked["content"][0]["text"]) or [0, 2])[1])
            content = {"type": "audio", "mime_type": "audio/l16", "sample_rate": 24000, "channels": 1,
                       "data": base64.b64encode(self.second * seconds).decode()}
        else:
            content = {"type": "text", "text": "This is what the recording says."}
        return self.answer(200, {"status": "completed", "steps": [{"type": "model_output", "content": [content]}]})

    def do_GET(self):
        """OpenAI's Realtime API: one WebSocket, one speech. A text that begins with "Answer:" is answered instead of read."""
        if self.path != "/v1/realtime?model=gpt-realtime-2.1-mini" or self.headers["upgrade"] != "websocket":
            return self.answer(404, {"error": {"code": "not_found", "message": "Not a request Waveform may send."}})
        self.close_connection = True
        accept = hashlib.sha1((self.headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        self.send_response(101)
        for name, value in (("upgrade", "websocket"), ("connection", "Upgrade"), ("sec-websocket-accept", base64.b64encode(accept).decode())):
            self.send_header(name, value)
        self.end_headers()
        self.event({"type": "session.created"})
        asked = self.message()
        while asked["type"] != "response.create":  # the speed comes first, if there is one
            asked = self.message()
        response = asked["response"]
        text = response["input"][0]["content"][0]["text"]
        if not (response["instructions"].startswith("Read the supplied text aloud exactly as written.")
                and response["audio"]["output"]["format"] == {"type": "audio/pcm", "rate": 24000}
                and text.startswith("<text>\n") and text.endswith("\n</text>")):
            return self.event({"type": "error", "error": {"type": "invalid_request_error", "message": "Not a request Waveform may send."}})
        text = text.removeprefix("<text>\n").removesuffix("\n</text>")
        with lock:
            provider["spoken"] += 1
            provider["key"] = self.headers["authorization"].removeprefix("Bearer ")
            provider["voice"] = response["audio"]["output"]["voice"]
        time.sleep(slow["provider"])
        for _ in range(int((re.search(r"(\d+) seconds", text) or [0, 2])[1])):
            self.event({"type": "response.output_audio.delta", "delta": base64.b64encode(self.second).decode()})
        self.event({"type": "response.output_audio_transcript.done", "transcript": "Certainly!" if text.startswith("Answer:") else text})
        self.event({"type": "response.done", "response": {"status": "completed", "status_details": None}})
        self.rfile.read(1)  # until Waveform says goodbye

    def event(self, body):
        raw = json.dumps(body).encode()
        size = bytes([len(raw)]) if len(raw) < 126 else b"\x7e" + struct.pack(">H", len(raw)) if len(raw) < 65536 else b"\x7f" + struct.pack(">Q", len(raw))
        self.wfile.write(b"\x81" + size + raw)

    def message(self):
        size = self.rfile.read(2)[1] & 127
        if size > 125:
            size = int.from_bytes(self.rfile.read(2 if size == 126 else 8), "big")
        mask = self.rfile.read(4)
        return json.loads(bytes(byte ^ mask[n % 4] for n, byte in enumerate(self.rfile.read(size))))

    def do_DELETE(self):
        with lock:
            provider["files"].remove(self.path.removeprefix("/v1beta/"))
        return self.answer(200, {})


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 256


class Options:
    accounts_api_url, app_id, permanent_origin, port, log = "http://127.0.0.1:9589", "briefcase", BRIEFCASE, 9600, ""
    issuers = ";".join(f"{scope}=waveform" for scope in briefcase.SCOPES)


PUBLIC = make_keys()
briefcase.Handler.stub = briefcase.Stub(Options, "test")
mail = Server(("0.0.0.0", 9443), Mail)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/tmp/mail.pem", "/tmp/mail.key")
mail.socket = context.wrap_socket(mail.socket, server_side=True)
for server in (mail, Server(("0.0.0.0", 9600), briefcase.Handler), Server(("0.0.0.0", 9700), Provider)):
    threading.Thread(target=server.serve_forever, daemon=True).start()
print("ready", flush=True)
Server(("0.0.0.0", 9589), Accounts).serve_forever()
