#!/usr/bin/env python3
"""Every API call at least once over HTTP: as it should be, without sign-in, with somebody else's sign-in, with wrong input.

Run by two-copies.sh. The calls go to both copies in turn. The list of calls comes from the router's own source, and a call
that has no test here makes the run fail."""

import base64
import itertools
import re
import time
import uuid

from waveform_test import BRIEFCASE, by_proof, check, call, mails, request, signed_in, until, webhook

copies = itertools.cycle((1, 2))
tried = set()
ada, bob, robot = signed_in(20), signed_in(21), signed_in("S20")  # the Silicon S20 is ada's
MP3 = ("audio/mpeg", b"ID3")


def t(method, route, expected, what, who=None, body=None, key=None, query="", **parts):
    """Tries one call and checks the status it answers with."""
    tried.add((method, route))
    answer = call(next(copies), method, route.format(**parts) + query, who, body, key)
    check(answer.status == expected, f"{method:6} {route}{query[:60]}: {what} ({expected})", answer)
    if expected >= 400 and answer.raw:
        assert answer.body["error"]["code"] and answer.body["error"]["message"], answer
    return answer


def key():
    return str(uuid.uuid4())


def health():
    for route in ("/healthz", "/readyz", "/health/live", "/health/ready", "/api/v1/capabilities"):
        t("GET", route, 200, "anybody")
    t("GET", "/api/v1/accounts", 200, "anybody learns where to sign in")
    for route in ("/api/contracts", "/api/v1/contracts"):
        t("GET", route, 200, "anybody")
    assert call(1, "GET", "/api/v1/nothing").status == 404
    assert call(1, "DELETE", "/api/v1/tts").status == 405


def sign_in():
    for route in ("/api/v1/me", "/api/v1/auth/me"):
        me = t("GET", route, 200, "signed in", ada).body["account"]
        assert me["uuid"] == "U20" and me["id"] == "c:user-20" and me["display_name"] == "Account U20", me
        check(me["pfp_url"] == "http://accounts.localhost:9589/v1/photos/U20?v=3", "an old photo link is shown with today's address", me)
        t("GET", route, 401, "without sign-in")
        t("GET", route, 401, "with nonsense", "Bearer nonsense")
        t("GET", route, 401, "with a sign-in for another app", signed_in(20, "&aud=briefcase"))
        t("GET", route, 401, "with a sign-in that ended", signed_in(20, "&age=7200"))
        t("GET", route, 401, "with a changed sign-in", ada[:-6] + "AAAAAA")
        t("GET", route, 403, "with another app's proof, which is for speech only", by_proof(20))
    assert t("GET", "/api/v1/me", 200, "a Silicon", robot).body["account"]["custodian"]["uuid"] == "U20"
    until(lambda: call(1, "GET", "/api/v1/silicons", ada).body.get("items") or call(1, "GET", "/api/v1/silicons", ada).body.get("silicons"), 15, "the Silicon shows up")
    assert "S20" in t("GET", "/api/v1/silicons", 200, "signed in", ada).raw.decode()
    assert "S20" not in t("GET", "/api/v1/silicons", 200, "somebody else sees only their own", bob).raw.decode()
    t("GET", "/api/v1/silicons", 401, "without sign-in")


def speech():
    route = "/api/v1/tts"
    text, mine = {"text": "Hello"}, key()
    made = t("POST", route, 200, "signed in", ada, text, mine).body
    assert made["storage"]["status"] == "stored" and made["file_url"].startswith(BRIEFCASE), made
    assert t("POST", route, 200, "the same again gives the same", ada, text, mine).body == made
    t("POST", route, 409, "the same key for something else", ada, {"text": "Bye"}, mine)
    t("POST", route, 200, "somebody else may use the same key", bob, text, mine)
    t("POST", route, 401, "without sign-in", None, text, key())
    t("POST", route, 400, "without a key", ada, text)
    for wrong, what in (({"text": ""}, "no text"), ({}, "text is missing"), ({"text": "x" * 5000}, "too much text"),
                        ({"text": "a", "extra": 1}, "an unknown field"), ({"text": "a", "provider_order": ["nobody"]}, "an unknown provider"),
                        ({"text": "a", "voice_profile": "nobody"}, "an unknown voice"), ({"text": "a", "lang": "!!"}, "a wrong language"),
                        (b"{", "broken JSON")):
        answer = call(next(copies), "POST", route, ada, wrong, key())
        check(answer.status in (400, 422), f"POST   {route}: {what} ({answer.status})", answer)
    check(call(1, "POST", route, ada, {"text": "x" * 400_000}, key()).status == 413, f"POST   {route}: far too much text (413)")
    t("POST", route, 400, "for another account", ada, text, key(), "?account=S20")
    t("POST", route, 403, "an app that may not", by_proof(20, "&app=stranger"), text, key())
    t("POST", route, 403, "a proof for something else", by_proof(20, "&scopes=waveform.stt"), text, key())
    t("POST", route, 401, "a proof Silicon Accounts does not know", "Proof sap_unknown", text, key())

    interface = by_proof(20)
    held = t("POST", route, 200, "another app with a proof", interface, text, key()).body
    route, one = "/api/v1/audio/{request_id}", {"request_id": held["request_id"]}
    audio = t("GET", route, 200, "the app that asked", interface, **one)
    assert audio.headers["content-type"] == "audio/mpeg" and len(audio.raw) > 1000, audio
    t("GET", route, 401, "without sign-in", **one)
    t("GET", route, 404, "somebody else", bob, **one)
    t("GET", route, 404, "somebody else's proof", by_proof(21), **one)
    t("GET", route, 404, "a request that never was", interface, request_id=key())
    wrong = call(1, "GET", "/api/v1/audio/nonsense", interface)
    check(wrong.status in (400, 404), f"GET    {route}: no id at all ({wrong.status})", wrong)

    route = "/api/v1/stt"
    media = base64.b64encode(audio.raw).decode()
    def upload(owner, handle):
        return request(f"{BRIEFCASE}/_stub/files", "POST", {"owner_uuid": owner, "owner_id": handle, "app": "waveform", "name": f"{key()}.mp3",
                                                           "content_type": "audio/mpeg", "base64": media}).body["permanent_url"]
    own, foreign, mine = upload("U20", "c:user-20"), upload("U21", "c:user-21"), key()
    written = t("POST", route, 200, "signed in", ada, {"file_url": own}, mine).body
    assert written["transcript"], written
    assert t("POST", route, 200, "the same again gives the same", ada, {"file_url": own}, mine).body == written
    t("POST", route, 200, "another app with a proof", interface, {"file_url": own}, key())
    t("POST", route, 401, "without sign-in", None, {"file_url": own}, key())
    t("POST", route, 404, "somebody else's file", ada, {"file_url": foreign}, key())
    t("POST", route, 404, "a file that is not there", ada, {"file_url": own + "x"}, key())
    t("POST", route, 400, "without a key", ada, {"file_url": own})
    t("POST", route, 400, "for another account", ada, {"file_url": own}, key(), "?account=S20")
    for wrong, what in (({}, "no file"), ({"file_url": "nonsense"}, "no address"), ({"file_url": "https://example.com/a.mp3"}, "an address elsewhere"),
                        ({"file_url": own, "language": "!!"}, "a wrong language"), ({"file_url": own, "extra": 1}, "an unknown field")):
        answer = call(next(copies), "POST", route, ada, wrong, key())
        check(answer.status in (400, 403, 422), f"POST   {route}: {what} ({answer.status})", answer)

    route = "/api/v1/stt/source-target"
    target = t("POST", route, 200, "signed in", ada, {}).body
    assert target["folder_path"] == "apps/waveform", target
    t("POST", route, 401, "without sign-in", None, {})
    t("POST", route, 400, "for another account", ada, {}, None, "?account=S20")
    wrong = call(1, "POST", route, ada, {"extra": 1})
    check(wrong.status in (400, 422), f"POST   {route}: an unknown field ({wrong.status})", wrong)
    return made["request_id"], held["request_id"]


def history(own, by_app):
    route = "/api/v1/jobs"
    items = t("GET", route, 200, "signed in", ada).body["items"]
    assert {own, by_app} <= {item["id"] for item in items}, items
    assert next(item for item in items if item["id"] == by_app)["issuing_app"] == "interface", items
    page = t("GET", route, 200, "one at a time", ada, query="?limit=1").body
    assert len(page["items"]) == 1
    second = t("GET", route, 200, "the next one", ada, query=f"?limit=1&cursor={page['next_cursor']}").body
    assert second["items"][0]["id"] != page["items"][0]["id"]
    assert own not in t("GET", route, 200, "somebody else sees only their own", bob).raw.decode()
    t("GET", route, 401, "without sign-in")
    t("GET", route, 403, "with another app's proof", by_proof(20))
    for query in ("?limit=0", "?limit=nonsense", "?cursor=nonsense", "?operation=nonsense"):
        t("GET", route, 400, "wrong input", ada, query=query)
    accounts(route)

    route = "/api/v1/jobs/{job_id}"
    assert t("GET", route, 200, "signed in", ada, job_id=own).body["id"] == own
    t("GET", route, 404, "somebody else", bob, job_id=own)
    t("GET", route, 401, "without sign-in", job_id=own)
    t("GET", route, 404, "a job that never was", ada, job_id=key())
    wrong = call(1, "GET", "/api/v1/jobs/nonsense", ada)
    check(wrong.status in (400, 404), f"GET    {route}: no id at all ({wrong.status})", wrong)


def accounts(route, method="GET", body=None, good=200):
    """Whose data a call may name: one's own and one's Silicons'."""
    t(method, route, good, "for one's own Silicon", ada, body, query="?account=si:bot-20")
    t(method, route, 403, "for somebody else", bob, body, query="?account=c:user-20")
    t(method, route, 403, "for somebody else's Silicon", bob, body, query="?account=S20")
    t(method, route, 404, "for an account that is not there", ada, body, query="?account=c:nobody")


def settings():
    route = "/api/v1/preferences"
    t("GET", route, 200, "signed in", ada)
    t("GET", route, 401, "without sign-in")
    accounts(route)
    order = {"tts_order": ["openai", "gemini", "elevenlabs"]}
    t("PATCH", route, 200, "signed in", ada, order)
    assert t("GET", route, 200, "it is saved", ada).body["tts_order"][0] == "openai"
    assert t("GET", route, 200, "not for somebody else", bob).body["tts_order"][0] != "openai"
    t("PATCH", route, 401, "without sign-in", None, order)
    accounts(route, "PATCH", order)
    t("PATCH", route, 400, "an unknown provider", ada, {"tts_order": ["nobody"]})
    t("PATCH", route, 400, "an unknown voice", ada, {"voice_profile": "nobody"})
    wrong = call(1, "PATCH", route, ada, {"extra": 1})
    check(wrong.status in (400, 422), f"PATCH  {route}: an unknown field ({wrong.status})", wrong)

    t("GET", "/api/v1/voice-profiles", 200, "signed in", ada)

    route, one, secret = "/api/v1/provider-keys", "/api/v1/provider-keys/{provider}", {"api_key": "made-up-key-for-this-test"}
    t("PUT", one, 204, "signed in", ada, secret, provider="openai")
    listed = t("GET", route, 200, "signed in", ada)
    check("openai" in listed.raw.decode() and secret["api_key"] not in listed.raw.decode(), "a saved key is never shown", listed)
    t("GET", route, 401, "without sign-in")
    accounts(route)
    t("PUT", one, 401, "without sign-in", None, secret, provider="openai")
    t("PUT", one, 403, "for somebody else", bob, secret, query="?account=c:user-20", provider="openai")
    t("PUT", one, 204, "for one's own Silicon", ada, secret, query="?account=S20", provider="gemini")
    t("PUT", one, 400, "an empty key", ada, {"api_key": ""}, provider="openai")
    wrong = call(1, "PUT", "/api/v1/provider-keys/nobody", ada, secret)
    check(wrong.status in (400, 404), f"PUT    {one}: an unknown provider ({wrong.status})", wrong)
    t("DELETE", one, 401, "without sign-in", provider="openai")
    t("DELETE", one, 403, "for somebody else", bob, query="?account=c:user-20", provider="openai")
    t("DELETE", one, 204, "signed in", ada, provider="openai")
    wrong = call(1, "DELETE", "/api/v1/provider-keys/nobody", ada)
    check(wrong.status in (400, 404), f"DELETE {one}: an unknown provider ({wrong.status})", wrong)

    route = "/api/v1/storage-authorizations"
    t("POST", route, 201, "signed in", ada)
    t("POST", route, 401, "without sign-in")
    t("POST", route, 403, "for one's Silicon, which has to do it itself", ada, query="?account=S20")
    t("POST", route, 403, "for somebody else", bob, query="?account=c:user-20")
    t("POST", route, 201, "the Silicon itself", robot)
    status = t("GET", route, 200, "signed in", ada)
    assert status.body["briefcase"]["status"] == "active" and b"sap_" not in status.raw, status
    t("GET", route, 401, "without sign-in")
    accounts(route)
    t("DELETE", route, 401, "without sign-in")
    accounts(route, "DELETE")
    t("DELETE", route, 200, "signed in", ada)
    assert t("GET", route, 200, "it is gone", ada).body["briefcase"]["status"] == "revoked"
    held = t("POST", "/api/v1/tts", 200, "without Briefcase, Waveform keeps the audio itself", ada, {"text": "Hello"}, key()).body
    assert held["storage"]["status"] == "held", held
    t("GET", "/api/v1/audio/{request_id}", 200, "and serves it", ada, request_id=held["request_id"])


def reports():
    route, mine, before = "/api/v1/reports", key(), len(mails())
    report = {"message": "Something is wrong", "client_version": "test"}
    first = t("POST", route, 202, "signed in", ada, report, mine).body
    assert t("POST", route, 202, "the same again is the same report", ada, report, mine).body["id"] == first["id"]
    t("POST", route, 409, "the same key for something else", ada, {"message": "Else"}, mine)
    t("POST", route, 401, "without sign-in", None, report, key())
    t("POST", route, 400, "without a key", ada, report)
    t("POST", route, 400, "without a message", ada, {"message": " "}, key())
    t("POST", route, 400, "a pull request elsewhere", ada, {**report, "pr": "https://example.com/pull/1"}, key())
    t("POST", route, 400, "with a secret in it", ada, {"message": "my token is sat_" + "a" * 40}, key())
    for n in range(9):
        assert call(next(copies), "POST", route, ada, {"message": f"Number {n}"}, key()).status == 202
    t("POST", route, 429, "the eleventh within an hour", ada, {"message": "One more"}, key())
    until(lambda: len(mails()) == before + 10, 90, "ten mails")


def events():
    route = "/webhooks/accounts"
    tried.add(("POST", route))

    def told(expected, what, *event, **how):
        answer = webhook(next(copies), *event, **how)
        check(answer.status == expected, f"POST   {route}: {what} ({expected})", answer)
        return answer

    def name():
        return call(next(copies), "GET", "/api/v1/me", bob).body["account"]

    now = time.time()
    profile = {"uuid": "U21", "membership_id": "waveform:U21", "changed": ["display_name"],
               "account": {"uuid": "U21", "membership_id": "waveform:U21", "kind": "carbon", "id": "c:user-21", "display_name": "Bob", "pfp_url": "", "version": 5}}
    once = key()
    told(200, "a new name", "account.updated", profile, event_id=once)
    assert name()["display_name"] == "Bob"
    again = told(200, "the same event a second time", "account.updated", {**profile, "account": {**profile["account"], "display_name": "Twice", "version": 9}}, event_id=once)
    check(name()["display_name"] == "Bob", "        changes nothing", again)
    told(200, "an older change that arrives late", "account.updated", {**profile, "account": {**profile["account"], "display_name": "Old", "version": 4}}, happened=now - 3600)
    check(name()["display_name"] == "Bob", "        changes nothing")
    renamed = {"uuid": "U21", "membership_id": "waveform:U21", "kind": "carbon", "old_id": "c:user-21", "new_id": "c:robert"}
    told(200, "a new id", "account.id_changed", renamed)
    assert name()["id"] == "c:robert"
    refused = webhook(1, "account.updated", profile, secret="whsec_somebody-else")
    check(refused.status == 401, f"POST   {route}: a wrong signature (401)", refused)
    refused = webhook(1, "account.updated", profile, signed=now - 3600)
    check(refused.status in (400, 401), f"POST   {route}: signed an hour ago ({refused.status})", refused)
    refused = call(1, "POST", route, None, {"type": "account.updated"})
    check(refused.status in (400, 401), f"POST   {route}: not signed ({refused.status})", refused)
    told(200, "an old sign-out", "membership.signed_out", {"uuid": "U21", "membership_id": "waveform:U21", "reason": "signed_out"}, happened=now - 3600)
    check(call(2, "GET", "/api/v1/me", bob).status == 200, "        leaves a newer sign-in alone")
    moved = {"uuid": "S20", "membership_id": "waveform:S20", "from": {"uuid": "U20", "id": "c:user-20"}, "to": {"uuid": "U22", "id": "c:user-22"}}
    told(200, "a Silicon gets another custodian", "silicon.custodian_changed", moved)
    told(200, "somebody signs out", "membership.signed_out", {"uuid": "U21", "membership_id": "waveform:U21", "reason": "signed_out"}, happened=now + 1)
    check(call(2, "GET", "/api/v1/me", bob).status == 401, "        and is out")


def retired():
    for method, route in sorted(calls()):
        if method == "ANY":
            for one in ("GET", "POST"):
                answer = call(next(copies), one, route, None, {} if one == "POST" else None)
                check(answer.status == 410, f"{one:6} {route}: gone (410)", answer)
            tried.add((method, route))


def calls():
    """Every call in the router, as (method, route)."""
    found = set()
    for file in ("/router/api.rs", "/router/control.rs"):
        with open(file, encoding="utf-8") as source:
            parts = source.read().split(".route(")[1:]
        for part in parts:
            route = re.match(r'\s*"([^"]+)"', part).group(1)
            depth, end = 1, 0
            while depth:
                depth += {"(": 1, ")": -1}.get(part[end], 0)
                end += 1
            methods = re.findall(r"\b(get|post|put|patch|delete|any|head|options)\(", part[:end])
            assert methods, route
            found |= {(method.upper(), route) for method in methods}
    return found


health()
sign_in()
own, by_app = speech()
history(own, by_app)
settings()
reports()
events()
retired()
missing = calls() - tried
check(not missing, f"all {len(calls())} calls of the router have a test", missing)
