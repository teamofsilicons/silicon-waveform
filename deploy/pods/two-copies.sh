#!/bin/bash
# Proves that several copies of Waveform's backend work as one, and tries every API call. It needs Docker and nothing else:
#
#   bash deploy/pods/two-copies.sh [IMAGE]
#
# Without IMAGE it builds one. The checks are in two_copies.py and every_call.py. Accounts, Briefcase, the mail service and
# the speech provider are stand-ins (services.py). Everything started here has a name that begins with waveform-pods, opens
# no port on this computer, and is removed at the end, also after a failure.
set -Eeuo pipefail
cd "$(dirname "$0")/../.."
source deploy/pods/start.sh
# during STEP COMMAND...: runs the command once the step says that its requests are running
during() {
  local step=$1; shift
  docker rm -f $n-step > /dev/null 2>&1 || true
  docker run -d --name $n-step --network $n $n-tools python /two_copies.py "$step" > /dev/null
  for _ in $(seq 60); do docker logs $n-step 2>&1 | grep -q RUNNING && break; sleep 0.5; done
  "$@"
  local end; end=$(docker wait $n-step)
  docker logs $n-step 2>&1 | grep -v RUNNING
  docker rm $n-step > /dev/null
  [ "$end" = 0 ]
}
signal() { docker kill -s "$1" $n-1 > /dev/null; }
ended() { # NUMBER: waits for the copy's own end and says how it was
  local code; code=$(docker wait $n-"$1")
  echo "        copy $1 ended with code $code"
  [ "$code" = 0 ]
}
quick=(-e WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS=1)

echo "The database is brought up to date by its own command"
# The certificate of the mail stand-in does not exist yet.
early=(-e SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt)
refusal=$(docker run --rm "${settings[@]}" "${early[@]}" "$image" serve 2>&1) && { echo "FAILED: serve started on an empty database"; exit 1; }
echo "$refusal" | grep -q 'waveform-api migrate' || { echo "FAILED: $refusal"; exit 1; }
echo "  ok    serve refuses an empty database and says what to do"
docker run --rm "${settings[@]}" "$image" migrate & first=$!
docker run --rm "${settings[@]}" "$image" migrate
wait $first
echo "  ok    two migrations at once do no harm"

copy 1 "${quick[@]}" "${early[@]}"
copy 2 "${quick[@]}" "${early[@]}"
step two_copies without_accounts
services
copy 1 "${quick[@]}"
copy 2 "${quick[@]}"
step two_copies together
echo "        database connections of each copy: $(sql "SELECT count(*) FROM pg_stat_activity WHERE datname='waveform' AND pid<>pg_backend_pid() GROUP BY client_addr" | xargs)"

echo "Every API call"
step every_call

echo "4. Copy 1 is told to stop in the middle of long requests"
sql "INSERT INTO waveform_account_keys(account_uuid, storage_actor_id, kind, source) SELECT 'U'||n, gen_random_uuid(), 'carbon', 'lookup' FROM generate_series(500,539) n;
     INSERT INTO waveform_accounts(account_uuid, kind) SELECT 'U'||n, 'carbon' FROM generate_series(500,539) n" > /dev/null
copy 1 -e WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS=40
during stopping signal TERM
ended 1

echo "4. Copy 1 may not take long enough"
# From here on both ask the stand-in of a speech provider, so that FFmpeg and the recordings sent there are tried too.
copy 1 "${paid[@]}" -e WAVEFORM_SHUTDOWN_TIMEOUT_SECONDS=20
copy 2 "${paid[@]}"
step two_copies account_check
during interrupted signal TERM
ended 1
step two_copies deleted

echo "Copy 1 is killed without a warning"
short=(-e WAVEFORM_TTS_DEADLINE_SECONDS=60 -e WAVEFORM_STT_DEADLINE_SECONDS=60 -e WAVEFORM_IDEMPOTENCY_LEASE_SECONDS=60
  -e WAVEFORM_GEMINI_TTS_TIMEOUT_SECONDS=12 -e WAVEFORM_ELEVENLABS_TIMEOUT_SECONDS=1 -e WAVEFORM_OPENAI_TTS_TIMEOUT_SECONDS=1
  -e WAVEFORM_GEMINI_STT_TIMEOUT_SECONDS=12 -e WAVEFORM_OPENAI_STT_TIMEOUT_SECONDS=1 -e WAVEFORM_DEEPGRAM_TIMEOUT_SECONDS=1
  -e WAVEFORM_ACCOUNTS_TIMEOUT_SECONDS=2 -e WAVEFORM_BRIEFCASE_TIMEOUT_SECONDS=2 -e WAVEFORM_BRIEFCASE_DOWNLOAD_TIMEOUT_SECONDS=2
  -e WAVEFORM_AUDIO_TIMEOUT_SECONDS=5 -e WAVEFORM_DATABASE_STATEMENT_TIMEOUT_SECONDS=3)
copy 1 "${paid[@]}" "${short[@]}"
during killed signal KILL

docker rm -f $n-1 $n-2 > /dev/null
copy 1 "${quick[@]}"
copy 2 "${quick[@]}"
step two_copies again

for c in 1 2; do docker stop -t 60 $n-$c > /dev/null; ended $c; done
echo "Both copies stopped by themselves. All checks passed."
