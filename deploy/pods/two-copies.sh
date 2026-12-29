#!/bin/bash
# Tests Waveform's backend as pods run it, and tries every API call. It needs Docker and nothing else:
#
#   bash deploy/pods/two-copies.sh [IMAGE]
#
# Without IMAGE it builds one. The checks are in every_call.py and two_copies.py. Accounts, Briefcase, the mail service and
# the speech provider are stand-ins (services.py). Everything started here has a name that begins with waveform-pods, opens
# no port on this computer, and is removed at the end. After a failure the other parts still run, and it ends with an error.
set -Eeuo pipefail
cd "$(dirname "$0")/../.."
source deploy/pods/start.sh
failures=()
part() { # FUNCTION TITLE
  echo; echo "== $2"
  set +e; trap - ERR
  (set -e; "$1"); local code=$?
  if [ $code != 0 ]; then failures+=("$2"); echo "  FAIL  this part ended with an error"; logs; [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error::$2: $(logs | tail -c 1500 | tr '\n' ' ')"; fi
  set -e; trap failed ERR
}
# during STEP COMMAND...: runs the command once the step says that its requests are running
during() {
  local step=$1; shift
  docker rm -f $n-step > /dev/null 2>&1 || true
  docker run -d --name $n-step --network $n -e GITHUB_ACTIONS $n-tools python /two_copies.py "$step" > /dev/null
  for _ in $(seq 60); do said $n-step RUNNING && break; sleep 0.5; done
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
accounts() { # FIRST LAST: Waveform knows these accounts and has never asked about them
  sql "INSERT INTO waveform_account_keys(account_uuid, storage_actor_id, kind, source) SELECT 'U'||n, gen_random_uuid(), 'carbon', 'lookup' FROM generate_series($1,$2) n;
       INSERT INTO waveform_accounts(account_uuid, kind) SELECT 'U'||n, 'carbon' FROM generate_series($1,$2) n" > /dev/null
}
quick=(-e WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS=1)
# The certificate of the mail stand-in does not exist before the stand-ins run.
early=(-e SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt)

migrate() {
  local refusal
  if refusal=$(docker run --rm "${settings[@]}" "${early[@]}" "$image" serve 2>&1); then echo "  FAIL  serve started on an empty database"; exit 1; fi
  [[ $refusal == *'waveform-api migrate'* ]] || { echo "  FAIL  $refusal"; exit 1; }
  echo "  ok    serve refuses an empty database and says what to do"
  docker run --rm "${settings[@]}" "$image" migrate & local first=$!
  docker run --rm "${settings[@]}" "$image" migrate
  wait $first
  echo "  ok    two migrations at once do no harm"
}
without_accounts() {
  copy 1 "${quick[@]}" "${early[@]}"; copy 2 "${quick[@]}" "${early[@]}"
  step two_copies without_accounts
}
every_call() {
  copy 1 "${quick[@]}"; copy 2 "${quick[@]}"
  step every_call
}
# The database of version 0.7.1 is this one without migration 21, which only adds a table, and 22, which only changes
# the default voice: a test in src/control/tests.rs looks at that one, here it finds nothing left to change.
upgrade() {
  docker rm -f $n-2 > /dev/null 2>&1 || true
  copy 1 "${quick[@]}"
  step two_copies before_update
  docker stop -t 60 $n-1 > /dev/null
  docker exec $n-db psql -U waveform -d postgres -qc "CREATE DATABASE old TEMPLATE waveform" -c "CREATE DATABASE twenty"
  docker exec $n-db psql -U waveform -d old -v ON_ERROR_STOP=1 -qc "DROP TABLE waveform_shared_limits" -c "DELETE FROM _sqlx_migrations WHERE version>20"
  local file number
  for file in migrations/*.sql; do
    number=${file#migrations/}
    [ "${number%%_*}" -gt 20 ] || docker exec -i $n-db psql -U waveform -d twenty -v ON_ERROR_STOP=1 -q -1 -f - < "$file" > /dev/null
  done
  tables() { docker exec $n-db pg_dump -U waveform --schema-only --exclude-table=_sqlx_migrations "$1" | grep -v '^\\' | shasum; }
  [ "$(tables old)" = "$(tables twenty)" ] || { echo "  FAIL  migrations 1 to 20 make another database"; exit 1; }
  echo "  ok    this database looks exactly as migrations 1 to 20 make it"
  rows() { docker exec $n-db pg_dump -U waveform --data-only --exclude-table=_sqlx_migrations --exclude-table=waveform_shared_limits old | grep -v '^\\' | sort; }
  local before after; before=$(rows)
  local old=(-e WAVEFORM_DATABASE_URL=postgres://waveform@$n-db/old)
  docker run --rm "${settings[@]}" "${old[@]}" "$image" migrate
  after=$(rows)
  [ "$before" = "$after" ] || { echo "  FAIL  migrate changed rows"; diff <(echo "$before") <(echo "$after") | cut -c1-200 | head; exit 1; }
  echo "  ok    migrate leaves all $(echo "$after" | grep -c '	') rows as they are"
  copy 1 "${paid[@]}" "${old[@]}"
  step two_copies after_update
}
together() {
  copy 1 "${quick[@]}"; copy 2 "${quick[@]}"
  step two_copies together
  echo "        database connections of each copy: $(sql "SELECT count(*) FROM pg_stat_activity WHERE datname='waveform' AND pid<>pg_backend_pid() GROUP BY client_addr" | xargs)"
}
stopped() {
  copy 1 -e WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS=40; copy 2 "${quick[@]}"
  during stopping signal TERM
  ended 1
}
# From here on the copies ask the stand-in of a speech provider, so that FFmpeg and the recordings sent there are tried too.
interrupted() {
  copy 1 "${paid[@]}" -e WAVEFORM_SHUTDOWN_TIMEOUT_SECONDS=20; copy 2 "${paid[@]}"
  during interrupted signal TERM
  ended 1
  step two_copies deleted
}
killed() {
  local short=(-e WAVEFORM_TTS_DEADLINE_SECONDS=75 -e WAVEFORM_STT_DEADLINE_SECONDS=60 -e WAVEFORM_IDEMPOTENCY_LEASE_SECONDS=75
    -e WAVEFORM_GEMINI_TTS_TIMEOUT_SECONDS=12 -e WAVEFORM_ELEVENLABS_TIMEOUT_SECONDS=1 -e WAVEFORM_OPENAI_TTS_TIMEOUT_SECONDS=1
    -e WAVEFORM_GEMINI_STT_TIMEOUT_SECONDS=12 -e WAVEFORM_OPENAI_STT_TIMEOUT_SECONDS=1 -e WAVEFORM_DEEPGRAM_TIMEOUT_SECONDS=1
    -e WAVEFORM_ACCOUNTS_TIMEOUT_SECONDS=2 -e WAVEFORM_BRIEFCASE_TIMEOUT_SECONDS=2 -e WAVEFORM_BRIEFCASE_DOWNLOAD_TIMEOUT_SECONDS=2
    -e WAVEFORM_AUDIO_TIMEOUT_SECONDS=5 -e WAVEFORM_DATABASE_STATEMENT_TIMEOUT_SECONDS=3)
  copy 1 "${paid[@]}" "${short[@]}"; copy 2 "${paid[@]}"
  during killed signal KILL
}
account_check() {
  copy 1 "${quick[@]}"; copy 2 "${quick[@]}"
  accounts 500 539
  step two_copies account_check
}
practice() {
  docker rm -f $n-1 $n-2 > /dev/null 2>&1 || true
  accounts 540 544
  sql "INSERT INTO waveform_shared_limits(name, window_started, used) VALUES ('old', now()-interval '1 day', 1)" > /dev/null
  copy 1 "${quick[@]}" -e WAVEFORM_TIMED_WORK=false -e WAVEFORM_IDEMPOTENCY_CLEANUP_INTERVAL_SECONDS=10
  step two_copies practice
  said $n-1 'WAVEFORM_TIMED_WORK is off' || { echo "  FAIL  it doesn't say that timed work is off"; exit 1; }
  [ "$(sql "SELECT count(*) FROM waveform_shared_limits WHERE name='old'")" = 1 ] || { echo "  FAIL  it deleted an expired row"; exit 1; }
  echo "  ok    it deletes nothing, and says at the start that timed work is off"
}
again() {
  copy 1 "${quick[@]}"; copy 2 "${quick[@]}"
  step two_copies again
  for c in 1 2; do docker stop -t 60 $n-$c > /dev/null; ended $c; done
}

part migrate "The database is brought up to date by its own command"
part without_accounts "Both copies start while Silicon Accounts does not answer"
services
part every_call "Every API call"
part upgrade "The database of version 0.7.1 gets the update, with its data"
part stopped "Copy 1 is told to stop in the middle of long requests"
part interrupted "Copy 1 may not take long enough"
part killed "Copy 1 is killed without a warning"
part account_check "The check for deleted accounts"
part practice "A practice copy of the live data does no timed work"
part again "Both start again with nothing kept, and end by themselves"
part together "Two copies work as one"

echo
if [ ${#failures[@]} != 0 ]; then
  printf 'FAILED: %s\n' "${failures[@]}"
  exit 1
fi
echo "All parts passed."
