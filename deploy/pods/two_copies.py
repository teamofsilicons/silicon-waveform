#!/usr/bin/env python3
"""The checks of two-copies.sh, one step per run: python two_copies.py STEP"""

import sys
import time

from waveform_test import (ACCOUNTS, BRIEFCASE, COPY, at_once, briefcase_file, by_proof, call, check, counts, mails, provider, request, run,
                           signed_in, slow, until, webhook)

TTS = "/api/v1/tts"


def speak(copy, who, key, text="Hello", timeout=120):
    """Asks for speech. An Idempotency-Key needs eight characters."""
    return call(copy, "POST", TTS, who, {"text": text}, key, timeout)


def ready(copy):
    return until(lambda: call(copy, "GET", "/readyz", timeout=3).status == 200, 60, f"copy {copy} is ready")


def without_accounts():
    for copy in COPY:
        ready(copy)
        check(call(copy, "GET", "/healthz").status == 200, f"copy {copy} runs and is ready")
    answer = call(1, "GET", "/api/v1/me", "Bearer eyJhbGciOiJFZERTQSIsImtpZCI6InRlc3QifQ.e30.AA")
    check(answer.status in (401, 503), "a sign-in cannot be checked meanwhile, and nothing breaks", answer)


def saved():
    print("1. What one copy saves, the other has at once")
    ada = signed_in(10)
    until(lambda: call(1, "GET", "/api/v1/me", ada).status == 200, 30, "copy 1 finds Silicon Accounts by itself")
    until(lambda: call(2, "GET", "/api/v1/me", ada).status == 200, 30, "copy 2 finds Silicon Accounts by itself")
    check(True, "one sign-in works on both copies")
    first = speak(1, ada, "first-speech")
    check(first.status == 200 and first.body["storage"]["status"] == "stored", "copy 1 makes speech and stores it in Briefcase", first)
    jobs = call(2, "GET", "/api/v1/jobs", ada).body["items"]
    check([job["id"] for job in jobs] == [first.body["request_id"]], "copy 2 shows it in the history", jobs)
    again = speak(2, ada, "first-speech")
    check(again.status == 200 and again.body == first.body, "the same request at copy 2 gets the same answer", again)


def kept():
    print("1. Audio that Waveform keeps itself")
    interface = by_proof(10)
    held = speak(1, interface, "held-speech")
    check(held.status == 200 and held.body["storage"]["status"] == "held", "copy 1 makes speech for another app and keeps it", held)
    path = "/api/v1/audio/" + held.body["request_id"]
    audio = [call(copy, "GET", path, interface) for copy in COPY]
    check(all(one.status == 200 and len(one.raw) > 1000 for one in audio) and audio[0].raw == audio[1].raw, "copy 2 serves the same audio", audio)


def same_key():
    print("The same Idempotency-Key at both copies at the same moment")
    bob = signed_in(2)
    call(1, "GET", "/api/v1/me", bob)
    both = at_once([lambda copy=copy: speak(copy, bob, "same-key") for copy in (1, 2)])
    check(sorted(one.status for one in both) == [200, 409], "one runs, the other hears that it is running", both)
    refused = next(one for one in both if one.status == 409)
    check(refused.headers["retry-after"] is not None, "and when to ask again", refused)
    later = [speak(copy, bob, "same-key") for copy in (1, 2)]
    check({one.body["request_id"] for one in later} == {next(one for one in both if one.status == 200).body["request_id"]}, "afterwards both give the one result", later)
    check(len(call(1, "GET", "/api/v1/jobs", bob).body["items"]) == 1, "it ran once")


def shared_limit():
    print("A limit counts over both copies")
    cat = signed_in(3)
    before = sum(n for name, n in counts().items() if "/by-id/c:nobody" in name)
    tried = [call(1 + n % 2, "GET", f"/api/v1/jobs?account=c:nobody-{n}", cat).status for n in range(34)]
    check(tried == [404] * 30 + [429] * 4, "30 accounts a minute may be looked up, not 30 per copy", tried)
    check(sum(n for name, n in counts().items() if "/by-id/c:nobody" in name) - before == 30, "Silicon Accounts was asked 30 times")


def signed_out():
    print("1. A sign-out counts everywhere at once")
    dan = signed_in(4)
    check([call(copy, "GET", "/api/v1/me", dan).status for copy in COPY] == [200, 200], "both copies know the sign-in")
    time.sleep(1.1)  # a sign-in of the same second would count as a new one
    told = webhook(1, "membership.signed_out", {"uuid": "U4", "membership_id": "waveform:U4", "reason": "signed_out"})
    check(told.status == 200, "Silicon Accounts tells copy 1", told)
    check([call(copy, "GET", "/api/v1/me", dan).status for copy in (2, 1)] == [401, 401], "copy 2 refuses it at once, and so does copy 1")
    eve = signed_in(5)
    check([call(copy, "GET", "/api/v1/me", eve).status for copy in COPY] == [200, 200], "another account works on")
    time.sleep(1.1)
    webhook(1, "account.deleted", {"uuid": "U5", "membership_id": "waveform:U5"})
    check(call(2, "GET", "/api/v1/me", eve).status == 401, "copy 2 refuses a deleted account at once")


def one_sign_in_ended():
    print("One of two sign-ins ends, and Silicon Accounts does not say which")
    laptop, phone = signed_in(6), signed_in(6)
    check([call(copy, "GET", "/api/v1/me", who).status for copy in COPY for who in (laptop, phone)] == [200] * 4, "both copies know both sign-ins")
    request(f"{ACCOUNTS}/_test/ended", "POST", {"token": laptop.removeprefix("Bearer ")})
    told = webhook(1, "membership.signed_out", {"uuid": "U6", "membership_id": "waveform:U6", "reason": "app_revoked"})
    check(told.status == 200, "Silicon Accounts tells copy 1 that one ended", told)
    until(lambda: [call(copy, "GET", "/api/v1/jobs", laptop).status for copy in COPY] == [401, 401], 35, "both copies refuse it")
    check(True, "both copies refuse it within 35 seconds")
    check([speak(copy, laptop, "after-the-end").status for copy in COPY] == [401, 401], "and it makes no speech either")
    check([call(copy, "GET", "/api/v1/jobs", phone).status for copy in COPY] == [200, 200], "the other sign-in works on")


def mailed_once():
    print("3. Timed work happens once")
    ada, before = signed_in(10), len(mails())
    slow(2)  # longer in the mail service, so that both timers come by meanwhile
    for n in range(4):
        sent = call(1 + n % 2, "POST", "/api/v1/reports", ada, {"message": f"Report {n}", "client_version": "test"}, f"report-{n}")
        check(sent.status == 202, f"report {n} is taken", sent)
    until(lambda: len(mails()) >= before + 4, 90, "all four are mailed")
    time.sleep(12)
    check(len(mails()) == before + 4, "each report is mailed once, with both timers running", mails()[before:])
    slow(0)


def crowd():
    print("More requests at once than database connections")
    before = len(asked_briefcase())
    slow(0.5)  # every one of these needs Silicon Accounts for a new Briefcase proof
    people = [signed_in(n) for n in range(100, 140)]
    start = time.monotonic()
    answers = at_once([lambda n=n, who=who: speak(1 + n % 2, who, f"crowd-number-{n}") for n, who in enumerate(people)])
    stored = [one for one in answers if one.status == 200 and one.body["storage"]["status"] == "stored"]
    held = [one for one in answers if one.status == 200 and one.body["storage"]["status"] == "held"]
    check(len(stored) + len(held) == 40, "40 first requests of 40 people all finish", [one for one in answers if one.status != 200][:3])
    print(f"        {time.monotonic() - start:.1f} s; {len(stored)} stored in Briefcase, {len(held)} kept by Waveform")
    quick = at_once([lambda n=n, who=who: call(1 + n % 2, "GET", "/api/v1/jobs", who) for n, who in enumerate(people * 5)])
    check(all(one.status == 200 for one in quick), "200 quick requests at once all finish", [one for one in quick if one.status != 200][:3])
    slow(0)
    refused = [one for one in asked_briefcase()[before:] if one["outcome"] not in ("accepted", "staged")]
    check(not refused, "Briefcase refused nothing", refused[:2])


def asked_briefcase():
    return request(f"{BRIEFCASE}/_stub/calls").body["calls"]


def stopping():
    """two-copies.sh sends SIGTERM to copy 1 after "RUNNING". Its speech takes 40 seconds."""
    ada, interface = signed_in(1), by_proof(1)
    call(1, "GET", "/api/v1/me", ada)
    start = time.monotonic()

    def long(who, key):
        answer = speak(1, who, key)
        return answer, time.monotonic() - start

    def meanwhile():
        time.sleep(2)
        print("RUNNING", flush=True)
        until(lambda: call(1, "GET", "/readyz", timeout=3).status == 503, 15, "copy 1 says that it is not ready")
        check(call(1, "GET", "/healthz").status == 200, "copy 1 says it is stopping and still alive")
        closing = call(1, "GET", "/api/v1/me", ada)
        check(closing.status == 200 and closing.headers["connection"] == "close", "a request just after the signal still works", closing)
        done = 0
        while time.monotonic() - start < 38:
            answer = call(2, "GET", "/api/v1/jobs", ada)
            check(answer.status == 200, "copy 2 answers", answer) if answer.status != 200 else None
            done += 1
            time.sleep(0.5)
        other = speak(2, ada, "while-stopping")
        check(other.status == 200, f"copy 2 answered {done} new requests meanwhile, and made speech", other)

    one, two, _ = at_once([lambda: long(ada, "long-one"), lambda: long(interface, "long-two"), meanwhile])
    for answer, seconds in (one, two):
        check(answer.status == 200 and seconds > 38, f"a request at copy 1 got its answer {seconds:.0f} s after it began", answer)
    check(speak(2, ada, "long-one").body == one[0].body, "copy 2 knows the result")


def transcribe(copy, who, key, link):
    return call(copy, "POST", "/api/v1/stt", who, {"file_url": link}, key)


def interrupted():
    """Both copies ask the stand-in of a speech provider now. two-copies.sh stops copy 1 after "RUNNING", and gives it 20 seconds."""
    ada, interface = signed_in(1), by_proof(1)
    ready(2)
    spoken = speak(1, interface, "through-ffmpeg", "5 seconds")
    check(spoken.status == 200 and spoken.body["provider"] == "gemini", "a provider speaks", spoken)
    audio = call(2, "GET", "/api/v1/audio/" + spoken.body["request_id"], interface).raw
    check(audio[:3] == b"ID3" or audio[0] == 255, f"FFmpeg makes an MP3 of it ({len(audio)} bytes, {spoken.body['duration_ms']} ms)", audio[:20])
    openai = lambda key, text: call(1, "POST", TTS, ada, {"text": text, "provider_order": ["openai"]}, key)
    spoken = openai("over-a-websocket", "Is this 3 seconds long?")
    check(spoken.status == 200 and spoken.body["provider"] == "openai" and spoken.body["duration_ms"] >= 3000, "OpenAI speaks over a WebSocket", spoken)
    check((provider()["key"], provider()["voice"]) == ("two-copies-openai", "cedar"), "with its key and the voice of the default profile", provider())
    answered = openai("answered-instead", "Answer: who are you?")
    check(answered.status == 502 and answered.body["error"]["reason"] == "words_changed", "a speech with other words is refused", answered)
    link = briefcase_file(1, audio)
    written = transcribe(1, ada, "written-down", link)
    check(written.status == 200, "a provider writes down a recording", written)
    check(provider()["uploaded"] == 1 and not provider()["files"], "and the recording is deleted there", provider())
    before = provider()["spoken"]
    slow(1, "provider")
    both = at_once([lambda copy=copy: speak(copy, ada, "paid-once") for copy in (1, 2)])
    check(sorted(one.status for one in both) == [200, 409] and provider()["spoken"] == before + 1, "the same request at both copies at once is paid once", both)

    slow(40, "provider")
    start = time.monotonic()

    def told():
        until(lambda: provider()["files"], 10, "the recording is at the provider")
        print("RUNNING", flush=True)

    one, two, _ = at_once([lambda: speak(1, ada, "too-long"), lambda: transcribe(1, ada, "too-long-too", link), told])
    for answer in (one, two):
        check(answer.status == 503 and answer.body["error"]["code"] == "service_restarting" and answer.headers["retry-after"],
              f"a request that takes too long hears so within {time.monotonic() - start:.0f} s, and when to ask again", answer)
    slow(0, "provider")
    time.sleep(1)
    check(speak(2, ada, "too-long").status == 200, "the same Idempotency-Key runs at copy 2 at once")
    check(transcribe(2, ada, "too-long-too", link).status == 200, "for the recording as well")


def deleted():
    check(provider()["uploaded"] == 3 and not provider()["files"], "before copy 1 ended it deleted the recording at the provider", provider())


def killed():
    """Copy 1 is killed after "RUNNING". A request there is held for WAVEFORM_IDEMPOTENCY_LEASE_SECONDS, here 75."""
    ada = signed_in(1)
    call(1, "GET", "/api/v1/me", ada)
    before = provider()["spoken"]
    slow(8, "provider")
    start = time.monotonic()

    def lost():
        try:
            return speak(1, ada, "killed-midway")
        except OSError:
            return None

    def told():
        until(lambda: provider()["spoken"] > before, 10, "the provider speaks")
        print("RUNNING", flush=True)

    answer, _ = at_once([lost, told])
    check(answer is None, "the connection breaks", answer)
    slow(0, "provider")
    first = speak(2, ada, "killed-midway")
    check(first.status == 409, "copy 2 thinks that it is still running", first)
    done = until(lambda: (lambda one: one if one.status != 409 else None)(speak(2, ada, "killed-midway")), 200, "copy 2 takes over")
    check(done.status == 200, f"copy 2 ran it again; the answer came {time.monotonic() - start:.0f} s after the first try", done)
    check(provider()["spoken"] == before + 2, "so the provider is paid twice")


def practice():
    """Copy 1 runs alone with WAVEFORM_TIMED_WORK=false. The accounts U540 to U544 are due, and expired rows wait to be deleted."""
    ada, before = signed_in(1), len(mails())
    until(lambda: call(1, "GET", "/api/v1/me", ada).status == 200, 30, "requests work")
    check(speak(1, ada, "practice").status == 200, "it makes speech")
    check(call(1, "POST", "/api/v1/reports", ada, {"message": "Practice"}, "practice").status == 202, "it takes a report")
    time.sleep(75)  # the account check would run after 60 seconds, the others every 5
    check(len(mails()) == before, "but mails nothing", mails()[before:])
    check(not any(counts().get(f"GET /v1/accounts/U{n}") for n in range(540, 545)), "and checks no account")


def again():
    ada, interface = signed_in(1), by_proof(1)
    for copy in COPY:
        ready(copy)
    until(lambda: call(1, "GET", "/api/v1/me", ada).status == 200, 30, "copy 1 answers")
    jobs = [call(copy, "GET", "/api/v1/jobs?limit=100", ada).body["items"] for copy in COPY]
    check(jobs[0] == jobs[1] and len(jobs[0]) >= 4, f"the history of {len(jobs[0])} requests is still there on both", jobs)
    held = speak(1, interface, "through-ffmpeg", "5 seconds")
    check(held.body.get("request_id") in [job["id"] for job in jobs[0]], "a repeated request gets its answer from then", held)
    audio = call(2, "GET", "/api/v1/audio/" + held.body["request_id"], interface)
    check(audio.status == 200 and len(audio.raw) > 1000, "the audio Waveform kept is still there", audio)


SAVED_KEY = "made-up-key-saved-before-the-update"


def before_update():
    """Fills the tables that matter for the account U30: history, answers, kept audio, settings, a provider key, a Briefcase proof."""
    ada, interface = signed_in(30), by_proof(30)
    until(lambda: call(1, "GET", "/api/v1/me", ada).status == 200, 30, "the copy answers")
    # First of all, because a repeated request with other settings counts as another request.
    check(call(1, "PATCH", "/api/v1/preferences", ada, {"tts_order": ["gemini", "openai", "elevenlabs"]}).status == 200, "settings")
    stored, held = speak(1, ada, "before-update"), speak(1, interface, "held-before-update")
    check([one.body["storage"]["status"] for one in (stored, held)] == ["stored", "held"], "two speeches, one in Briefcase and one kept by Waveform", stored)
    audio = call(1, "GET", "/api/v1/audio/" + held.body["request_id"], interface).raw
    check(transcribe(1, ada, "written-before-update", briefcase_file(30, audio)).status == 200, "a recording")
    check(call(1, "PUT", "/api/v1/provider-keys/gemini", ada, {"api_key": SAVED_KEY}).status == 204, "a provider key")
    check(call(1, "GET", "/api/v1/me", signed_in(31)).status == 200, "somebody else")
    told = webhook(1, "membership.signed_out", {"uuid": "U31", "membership_id": "waveform:U31", "reason": "signed_out"})
    check(told.status == 200, "who signs out", told)


def after_update():
    ada, interface = signed_in(30), by_proof(30)
    until(lambda: call(1, "GET", "/api/v1/me", ada).status == 200, 30, "the copy answers")
    before, proofs = provider()["spoken"], counts().get("POST /v1/proofs/user-verification")
    jobs = call(1, "GET", "/api/v1/jobs", ada).body["items"]
    check([(job["operation"], job["status"]) for job in jobs] == [("stt", "completed"), ("tts", "completed"), ("tts", "completed")], "the history is there", jobs)
    stored, held = speak(1, ada, "before-update"), speak(1, interface, "held-before-update")
    check([one.body.get("request_id") for one in (held, stored)] == [job["id"] for job in jobs[1:]] and provider()["spoken"] == before,
          "a request from before the update gets its answer from then, and is not paid again", (stored, held))
    audio = call(1, "GET", "/api/v1/audio/" + jobs[1]["id"], interface)
    check(audio.status == 200 and len(audio.raw) > 1000, "the audio Waveform kept is there", audio)
    settings = call(1, "GET", "/api/v1/preferences", ada)
    check(settings.body["tts_order"] == ["gemini", "openai", "elevenlabs"], "the settings are there", settings)
    fresh = speak(1, ada, "after-update")
    check(fresh.status == 200 and provider()["key"] == SAVED_KEY, "the saved provider key can be read and is used", (fresh, provider()["key"]))
    check(fresh.body["storage"]["status"] == "stored" and counts().get("POST /v1/proofs/user-verification") == proofs, "and so is the access to Briefcase", fresh)
    check(call(1, "GET", "/api/v1/me", signed_in(31, "&age=600")).status == 401, "who signed out before the update stays out")
    check(call(1, "GET", "/api/v1/me", signed_in(31)).status == 200, "and can sign in again")


def account_check():
    """two-copies.sh added the accounts U500 to U539, which are due for the check that runs every minute."""
    until(lambda: counts().get("GET /v1/accounts/U539"), 90, "the check comes by")
    time.sleep(8)
    asked = {n: counts().get(f"GET /v1/accounts/U{n}", 0) for n in range(500, 540)}
    check(set(asked.values()) == {1}, "3. Silicon Accounts was asked once about each of 40 accounts, by both copies together", asked)


STEPS = {"together": (saved, kept, same_key, shared_limit, signed_out, one_sign_in_ended, mailed_once, crowd)}
run(*STEPS.get(sys.argv[1]) or (globals()[sys.argv[1]],))
