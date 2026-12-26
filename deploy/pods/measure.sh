#!/bin/bash
# Measures one copy: image size, idle memory and processor time, requests a second, and memory with large recordings.
#
#   bash deploy/pods/measure.sh [IMAGE]
#
# It uses the same stand-ins as two-copies.sh, needs only Docker, and removes everything it started. The numbers depend on
# the computer, so compare only runs on the same one.
set -Eeuo pipefail
cd "$(dirname "$0")/../.."
source deploy/pods/start.sh
docker run --rm "${settings[@]}" "$image" migrate > /dev/null
services
measure() { docker run --rm --name $n-step --network $n -v $n-certs:/certs:ro $n-tools python /measure.py "$@"; }
cgroup() { docker exec $n-1 cat "/sys/fs/cgroup/$1"; }
mb() { echo "$(($1 / 1048576)) MB"; }
ready() { for _ in $(seq 60); do docker logs $n-1 2>&1 | grep -q listening && break; sleep 0.5; done; }

echo "Image: $(mb "$(docker image inspect -f '{{.Size}}' "$image")") unpacked"

small=(--cpus 0.25 --memory 128m --memory-swap 128m)
copy 1 "${small[@]}" "${paid[@]}"; ready; sleep 15
before=$(cgroup cpu.stat | awk '/usage_usec/{print $2}'); sleep 60
after=$(cgroup cpu.stat | awk '/usage_usec/{print $2}')
echo "Idle: $(mb "$(cgroup memory.current)"), $(((after - before) / 1000)) ms of processor time in a minute, $(cgroup pids.current) threads"
measure load GET /api/v1/jobs
measure load GET /api/v1/me
measure load POST /api/v1/tts
echo "Highest memory so far: $(mb "$(cgroup memory.peak)")"

docker run --rm --entrypoint /usr/bin/ffmpeg "$image" -loglevel error -f lavfi -i sine=220 -t 1600 -b:a 128k -f mp3 pipe:1 \
  | docker exec -i $n-services sh -c 'cat > /certs/large.mp3'
for many in 1 8 20; do
  copy 1 --memory 3g --memory-swap 3g "${paid[@]}"; ready
  measure transcribe $many
  echo "  highest memory with $many large recordings at once: $(mb "$(cgroup memory.peak)")"
done
for many in 1 8; do
  copy 1 --memory 3g --memory-swap 3g "${paid[@]}"; ready
  measure speak $many
  echo "  highest memory with $many long speeches at once: $(mb "$(cgroup memory.peak)")"
done
