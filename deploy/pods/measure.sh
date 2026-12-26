#!/bin/bash
# Measures one copy: image size, idle memory and processor time, requests a second, and memory with large recordings.
#
#   bash deploy/pods/measure.sh [IMAGE [quick]]
#
# With `quick` it leaves out the large recordings.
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

echo "Image: $(mb "$(docker image inspect -f '{{.Size}}' "$image")") unpacked"

small=(--cpus 0.25 --memory 128m --memory-swap 128m)
copy 1 "${small[@]}" "${paid[@]}"; sleep 15
before=$(cgroup cpu.stat | awk '/usage_usec/{print $2}'); sleep 60
after=$(cgroup cpu.stat | awk '/usage_usec/{print $2}')
echo "Idle: $(mb "$(cgroup memory.current)"), $(((after - before) / 1000)) ms of processor time in a minute, $(cgroup pids.current) threads"
for what in 'GET /api/v1/jobs' 'GET /api/v1/me' 'POST /api/v1/tts'; do
  before=$(sql "SELECT pg_current_wal_insert_lsn()")
  result=$(measure load $what)
  echo "$result, $(($(sql "SELECT (pg_current_wal_insert_lsn() - '$before')::bigint") / ${result%% *})) bytes written by the database for each"
done
echo "Highest memory so far: $(mb "$(cgroup memory.peak)")"
copy 1 "${paid[@]}"; measure load POST /api/v1/tts
echo "On $(nproc) cores without a limit: $(cgroup pids.peak) threads at most, FFmpeg's included, and $(docker exec $n-1 ls /proc/1/task | wc -l) of the server afterwards"
[ "${2:-}" != quick ] || exit 0

docker run --rm --entrypoint /usr/bin/ffmpeg "$image" -loglevel error -f lavfi -i sine=220 -t 1600 -b:a 128k -f mp3 pipe:1 \
  | docker exec -i $n-services sh -c 'cat > /certs/large.mp3'
free=(-e WAVEFORM_MAX_LOADED_MEDIA_BYTES=1099511627776 -e WAVEFORM_AUDIO_MAX_PROCESSES=1024)
much() { # WHAT HOW_MANY [SETTING...]: the highest memory of a fresh copy, FFmpeg included
  local what=$1 many=$2; shift 2
  copy 1 --memory 6g --memory-swap 6g "${paid[@]}" "$@"
  measure "$what" "$many"
  echo "  highest memory: $(mb "$(cgroup memory.peak)")"
}
echo "Without a limit for recordings and FFmpeg"
for many in 1 8 20; do much transcribe $many "${free[@]}"; done
much speak 8 "${free[@]}"
echo "With the limits"
for many in 1 8 20; do much transcribe $many; done
for many in 1 8 16; do much speak $many; done
much mixed 16
