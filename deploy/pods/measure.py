#!/usr/bin/env python3
"""The requests of measure.sh: python measure.py load METHOD PATH, transcribe N, speak N, or mixed N"""

import http.client
import json
import sys
import threading
import time
import uuid

from waveform_test import at_once, briefcase_file, call, provider, signed_in, slow, until

SECONDS, CLIENTS = 15, 8


def load(method, path):
    who = signed_in(1)
    until(lambda: call(1, "GET", "/api/v1/me", who).status == 200, 30, "the copy answers")
    call(1, "POST", "/api/v1/tts", who, {"text": "Hello"}, str(uuid.uuid4()))
    times, wrong, end = [], [], time.monotonic() + SECONDS

    def client():
        connection = http.client.HTTPConnection("waveform-pods-1", 8080, timeout=60)
        while time.monotonic() < end:
            headers = {"authorization": who, "content-type": "application/json", "idempotency-key": str(uuid.uuid4())}
            start = time.monotonic()
            connection.request(method, path, json.dumps({"text": "Hello"}) if method == "POST" else None, headers)
            answer = connection.getresponse()
            answer.read()
            times.append(time.monotonic() - start)
            if answer.status != 200:
                wrong.append(answer.status)

    clients = [threading.Thread(target=client) for _ in range(CLIENTS)]
    for one in clients:
        one.start()
    for one in clients:
        one.join()
    times.sort()
    print(f"{len(times)} times {method} {path}, {CLIENTS} at once: {len(times) / SECONDS:.0f} a second, half within {times[len(times) // 2] * 1000:.0f} ms, "
          f"95 of 100 within {times[len(times) * 95 // 100] * 1000:.0f} ms, {len(wrong)} failed {sorted(set(wrong))}", flush=True)


def large(many, one):
    until(lambda: call(1, "GET", "/api/v1/me", signed_in(1)).status == 200, 30, "the copy answers")
    slow(10, "provider")  # so that all are in memory at the same time
    start = time.monotonic()

    def timed(n):
        try:
            answer = one(n)
        except OSError:
            return "no answer", 0, None
        return answer.status, time.monotonic() - start, answer

    done = at_once([lambda n=n: timed(n) for n in range(many)])
    slow(0, "provider")
    print(f"{many} at once: {[status for status, *_ in done]}, the last after {max(seconds for _, seconds, _ in done):.0f} s", flush=True)
    for status, _, answer in done:
        if status != 200:
            print(f"  {answer}", flush=True)


def recordings():
    """What transcribes the large recording for request number n. Five accounts take turns."""
    with open("/certs/large.mp3", "rb") as file:
        audio = file.read()
    print(f"Recordings of {len(audio) / 1048576:.1f} MB", flush=True)
    accounts = [(signed_in(number), briefcase_file(number, audio)) for number in range(1, 6)]

    def one(n):
        who, link = accounts[n % 5]
        return call(1, "POST", "/api/v1/stt", who, {"file_url": link}, str(uuid.uuid4()), 600)
    return one


def transcribe(many):
    large(int(many), recordings())


def mixed(many):
    """Eight large recordings are held until the provider answers. Meanwhile `many` clients make speech of a minute."""
    one, who, before = recordings(), signed_in(6), provider()["written"]
    until(lambda: call(1, "GET", "/api/v1/me", who).status == 200, 30, "the copy answers")
    slow(40, "provider")
    answers = []
    held = threading.Thread(target=lambda: answers.extend(at_once([lambda n=n: one(n).status for n in range(8)])))
    held.start()
    until(lambda: provider()["written"] == before + 8, 60, "all eight recordings are at the provider")
    slow(0, "provider")
    end, spoken = time.monotonic() + 20, []

    def client():
        while time.monotonic() < end:
            spoken.append(call(1, "POST", "/api/v1/tts", who, {"text": "Hum for 60 seconds"}, str(uuid.uuid4())).status)

    at_once([client] * int(many))
    held.join()
    print(f"8 recordings held, {many} speaking: {len(spoken)} speeches {sorted(set(spoken))}, recordings {sorted(set(answers))}", flush=True)


def speak(many):
    print("Speech of 5 minutes (14 MB from the provider)", flush=True)
    who = signed_in(1)
    large(int(many), lambda n: call(1, "POST", "/api/v1/tts", who, {"text": "Hum for 300 seconds"}, str(uuid.uuid4()), 600))


globals()[sys.argv[1]](*sys.argv[2:])
