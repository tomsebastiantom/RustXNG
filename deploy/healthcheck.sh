#!/usr/bin/env bash
# Container probe without curl/wget: /healthz must answer 200 and /readyz must
# answer at all (200 ready, 503 not ready). Uses bash's /dev/tcp, present in
# the debian-slim runtime image.
set -euo pipefail

host=127.0.0.1
port=29483

request() {
  exec 3<>"/dev/tcp/$host/$port"
  printf 'GET /%s HTTP/1.0\r\nHost: %s\r\n\r\n' "$1" "$host" >&3
  head -n 1 <&3
  exec 3<&- 3>&-
}

status=$(request healthz)
if [[ "$status" != *" 200 "* ]]; then
  echo "healthz answered: $status" >&2
  exit 1
fi

status=$(request readyz)
case "$status" in
  *" 200 "* | *" 503 "*) ;;
  *)
    echo "readyz answered: $status" >&2
    exit 1
    ;;
esac
