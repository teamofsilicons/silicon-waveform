# What two-copies.sh and measure.sh share. They read it with `source`; it starts Postgres and defines how a copy is started.
exec < /dev/null
n=waveform-pods
image="${1:-$n}"
clean() {
  docker ps -aq --filter "name=^$n-" | xargs docker rm -fv > /dev/null 2>&1 || true
  docker network rm $n > /dev/null 2>&1 || true
  docker volume rm $n-certs > /dev/null 2>&1 || true
}
logs() { # what the copies wrote, without the many lines about normal work
  for c in 1 2 services step; do
    echo "--- $n-$c:"
    docker logs $n-$c 2>&1 | grep -v '"level":"INFO"' | tail -20 | cut -c1-600 || true
  done
}
failed() { trap - ERR; logs; }
trap clean EXIT
trap failed ERR
clean
[ $# -gt 0 ] || docker build -q -t "$image" .
docker build -q -t $n-tools -f - . > /dev/null << 'EOF'
FROM python:3.13-alpine
RUN apk add --no-cache openssl
COPY scripts/dev_briefcase_stub.py deploy/pods/waveform_test.py deploy/pods/services.py deploy/pods/two_copies.py deploy/pods/every_call.py deploy/pods/measure.py /
COPY src/api/mod.rs /router/api.rs
COPY src/control/mod.rs /router/control.rs
EOF
docker network create $n > /dev/null
docker volume create $n-certs > /dev/null

docker run -d --name $n-db --network $n -e POSTGRES_USER=waveform -e POSTGRES_HOST_AUTH_METHOD=trust \
  postgres:18-alpine > /dev/null
for _ in $(seq 60); do docker exec $n-db pg_isready -q -h 127.0.0.1 -U waveform && break; sleep 1; done
sql() { docker exec $n-db psql -U waveform -Atc "$1"; }

# As a pod runs it: read-only disk, no administrator, no special rights. Plain http is allowed only to names ending in
# .localhost, and only outside production; so are prerecorded speech and its delay.
settings=(
  --network $n --read-only --tmpfs /tmp:size=16m --cap-drop ALL --security-opt no-new-privileges
  --memory 1g --memory-swap 1g -v $n-certs:/certs:ro -e SSL_CERT_FILE=/certs/ca.pem
  -e WAVEFORM_ENVIRONMENT=development -e WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN=false -e WAVEFORM_SPEECH_FIXTURES=true
  -e WAVEFORM_DATABASE_URL=postgres://waveform@$n-db/waveform
  -e SILICON_WAVEFORM_BACKEND_URL=https://backend.waveform.example.test
  -e SILICON_ACCOUNTS_BACKEND_URL=http://accounts.localhost:9589
  -e SILICON_BRIEFCASE_BACKEND_URL=http://briefcase.localhost:9600 -e SILICON_BRIEFCASE_URL=http://briefcase.localhost:9600
  -e WAVEFORM_APP_SECRET=two-copies-test -e WAVEFORM_ACCOUNTS_WEBHOOK_SECRET=whsec_two-copies-test
  -e WAVEFORM_PROOF_ISSUERS="waveform.tts=interface;waveform.stt=interface"
  -e WAVEFORM_ENCRYPTION_KEY=0101010101010101010101010101010101010101010101010101010101010101
  -e WAVEFORM_IDEMPOTENCY_DIGEST_KEY=two-copies-test-two-copies-test-two-copies
  -e WAVEFORM_POSTMARK_TOKEN=two-copies-test -e WAVEFORM_POSTMARK_URL=https://mail.localhost:9443/email
)
# said CONTAINER TEXT: whether the container's log has the text. `docker logs | grep -q` would sometimes say no although it
# has: grep stops reading at the text, and with pipefail the pipe that breaks then counts as a failure.
said() { case "$(docker logs "$1" 2>&1)" in *"$2"*) return 0;; *) return 1;; esac; }
# copy NUMBER [SETTING...]: starts a copy, with nothing left from the one before it, and waits until it answers
copy() {
  local c=$1; shift
  docker rm -f $n-"$c" > /dev/null 2>&1 || true
  docker run -d --name $n-"$c" "${settings[@]}" "$@" "$image" serve > /dev/null
  for _ in $(seq 120); do
    said $n-"$c" "is listening" && return 0
    [ "$(docker inspect -f '{{.State.Running}}' $n-"$c")" = true ] || break
    sleep 0.5
  done
  echo "  FAIL  copy $c did not start: $(docker logs --tail 5 $n-"$c" 2>&1)"
  return 1
}
step() { docker rm -f $n-step > /dev/null 2>&1 || true; docker run --rm --name $n-step --network $n -e GITHUB_ACTIONS $n-tools python "/$1.py" "${@:2}"; }
# services: starts the stand-ins and waits for them
services() {
  docker run -d --name $n-services --network $n --network-alias accounts.localhost --network-alias pages.localhost \
    --network-alias briefcase.localhost --network-alias mail.localhost --network-alias provider.localhost \
    -v $n-certs:/certs $n-tools python /services.py > /dev/null
  for _ in $(seq 60); do said $n-services ready && break; sleep 0.5; done
}
# Settings of a copy that asks the stand-in of a speech provider instead of answering with prerecorded speech
paid=(-e WAVEFORM_SPEECH_FIXTURES=false -e WAVEFORM_GEMINI_API_KEY=two-copies-test
  -e WAVEFORM_GEMINI_BASE_URL=http://provider.localhost:9700/v1beta -e WAVEFORM_OPENAI_API_KEY=two-copies-openai
  -e WAVEFORM_OPENAI_BASE_URL=http://provider.localhost:9700/v1)
