#!/usr/bin/env python3
"""The requests of measure.sh: python measure.py load METHOD PATH, transcribe N, or speak N"""

import http.client
import json
import sys
import threading
import time
import uuid

from waveform_test import at_once, briefcase_file, call, signed_in, slow, until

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
    print(f"{method} {path}, {CLIENTS} at once: {len(times) / SECONDS:.0f} a second, half within {times[len(times) // 2] * 1000:.0f} ms, "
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


def transcribe(many):
    with open("/certs/large.mp3", "rb") as file:
        audio = file.read()
    print(f"Recordings of {len(audio) / 1048576:.1f} MB", flush=True)
    who = signed_in(1)
    link = briefcase_file(1, audio)
    large(int(many), lambda n: call(1, "POST", "/api/v1/stt", who, {"file_url": link}, str(uuid.uuid4()), 600))


def speak(many):
    print("Speech of 5 minutes (14 MB from the provider)", flush=True)
    who = signed_in(1)
    large(int(many), lambda n: call(1, "POST", "/api/v1/tts", who, {"text": "Hum for 300 seconds"}, str(uuid.uuid4()), 600))


globals()[sys.argv[1]](*sys.argv[2:])
