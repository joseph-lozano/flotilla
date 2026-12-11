#!/bin/sh
case "$1" in
  --version)
    if [ "$FAKE_GH_MODE" = old ]; then echo "gh version 2.40.1 (2023-12-13)"; else echo "gh version 2.100.0 (2026-09-30)"; fi ;;
  auth)
    if [ "$2" = status ]; then echo '{"hosts":{}}'; exit 1; fi
    if [ "$2" = token ]; then exit 1; fi ;;
esac
