#!/bin/sh
# Builds and starts the test RDP server on localhost:3390 (user rdm, password rdm).
set -e
cd "$(dirname "$0")"
docker build -q -t rdm-xrdp .
docker rm -f rdm-xrdp >/dev/null 2>&1 || true
docker run -d --name rdm-xrdp -p 127.0.0.1:3390:3389 rdm-xrdp
