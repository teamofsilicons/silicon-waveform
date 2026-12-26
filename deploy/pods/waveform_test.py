"""What the tests in this folder share: calling the copies and the stand-ins, and saying what was checked."""

import base64
import concurrent.futures
import hashlib
import hmac
import json
import os
import sys
import time
import traceback
import urllib.error
import urllib.request
import uuid

COPY = {1: "http://waveform-pods-1:8080", 2: "http://waveform-pods-2:8080"}
ACCOUNTS = "http://accounts.localhost:9589"
BRIEFCASE = "http://briefcase.localhost:9600"
WEBHOOK_SECRET = "whsec_two-copies-test"


class Answer:
    def __init__(self, status, headers, raw):
        self.status, self.headers, self.raw = status, headers, raw

    @property
    def body(self):
        return json.loads(self.raw)

    def __repr__(self):
        return f"{self.status} {self.raw[:300]!r}"


def request(url, method="GET", body=None, headers=None, timeout=120):
    data = body if isinstance(body, bytes) or body is None else json.dumps(body).encode()
    asked = urllib.request.Request(url, data, {"content-type": "application/json", **(headers or {})}, method=method)
    try:
        with urllib.request.urlopen(asked, timeout=timeout) as answer:
            return Answer(answer.status, answer.headers, answer.read())
    except urllib.error.HTTPError as refused:
        return Answer(refused.code, refused.headers, refused.read())


def call(copy, method, path, who=None, body=None, key=None, timeout=120):
    """One call to a copy. `who` is the whole Authorization header."""
    headers = {**({"authorization": who} if who else {}), **({"idempotency-key": key} if key else {})}
    return request(COPY[copy] + path, method, body, headers, timeout)


def signed_in(account, more=""):
    """The Authorization header of an account: a number, or a uuid such as `S7`."""
    return "Bearer " + request(f"{ACCOUNTS}/_test/token?uuid={uuid_of(account)}{more}").body["token"]


def by_proof(account, more=""):
    """The Authorization header of another app that acts for the account."""
    return "Proof " + request(f"{ACCOUNTS}/_test/proof?uuid={uuid_of(account)}{more}").body["proof"]


def uuid_of(account):
    return account if isinstance(account, str) else f"U{account}"


def webhook(copy, kind, data, *, event_id=None, happened=None, signed=None, secret=WEBHOOK_SECRET):
    """An event as Silicon Accounts sends it. `happened` and `signed` are times in seconds."""
    happened = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(happened or time.time()))
    event = {"event_id": event_id or str(uuid.uuid4()), "type": kind, "occurred_at": happened, "app_id": "waveform",
             "silicon": None, "data": data}
    raw, signed = json.dumps(event).encode(), str(int(signed or time.time()))
    signature = hmac.new(secret.encode(), f"{signed}.".encode() + raw, hashlib.sha256).hexdigest()
    return request(COPY[copy] + "/webhooks/accounts", "POST", raw,
                   {"x-accounts-timestamp": signed, "x-accounts-signature": f"v1={signature}"})


def counts():
    return request(f"{ACCOUNTS}/_test/counts").body


def mails():
    return request(f"{ACCOUNTS}/_test/mails").body


def provider():
    return request(f"{ACCOUNTS}/_test/provider").body


def slow(seconds, what="seconds"):
    request(f"{ACCOUNTS}/_test/slow", "POST", {what: seconds})


def briefcase_file(number, audio):
    """Puts an MP3 into the Waveform folder of a Carbon and returns its link."""
    file = {"owner_uuid": f"U{number}", "owner_id": f"c:user-{number}", "app": "waveform", "name": f"{uuid.uuid4()}.mp3",
            "content_type": "audio/mpeg", "base64": base64.b64encode(audio).decode()}
    return request(f"{BRIEFCASE}/_stub/files", "POST", file).body["permanent_url"]


failures = []


def check(right, what, got=""):
    """Says whether something is as it should be. After a failure the checks go on, and run() ends with an error."""
    print(f"  {'ok  ' if right else 'FAIL'}  {what}{'' if right else f': {str(got)[:1500]}'}", flush=True)
    if not right:
        failures.append(what)
        if os.environ.get("GITHUB_ACTIONS"):  # shows it on the pull request
            print(f"::error::{what}: {str(got)[:700]!r}", flush=True)


def sure(right, got=""):
    """Like check(), but says nothing when all is well."""
    if not right:
        line = traceback.extract_stack()[-2]
        check(False, f"line {line.lineno}: {line.line}", got)


def run(*parts):
    """Runs all parts, also after one that broke off, and ends the program with an error if anything failed."""
    for part in parts:
        try:
            part()
        except Exception:  # pylint: disable=broad-except
            check(False, f"{part.__name__} broke off", traceback.format_exc())
    if failures:
        sys.exit(f"{len(failures)} failed")


def until(done, seconds, what):
    """Waits until `done()` answers something true, and returns that."""
    end = time.monotonic() + seconds
    while True:
        try:
            if result := done():
                return result
        except OSError:
            pass
        if time.monotonic() > end:
            raise TimeoutError(f"{what}: not within {seconds} seconds")
        time.sleep(0.2)


def at_once(calls):
    """Runs all calls at the same time and returns their answers in order."""
    with concurrent.futures.ThreadPoolExecutor(len(calls)) as pool:
        return [future.result() for future in [pool.submit(one) for one in calls]]
