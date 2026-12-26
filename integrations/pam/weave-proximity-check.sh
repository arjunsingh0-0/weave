#!/usr/bin/env bash
# Optional PAM helper for Phase 4 Proximity Auto-Unlock (GDM / sudo)
# Succeeds (exit 0) ONLY if weaved wrote a fresh (< 30s) proximity attestation token
# owned by the target user with mode 0600 in /run/user/<uid>/weave-proximity.
set -euo pipefail

USER_NAME="${PAM_USER:-${USER:-}}"
[ -n "$USER_NAME" ] || exit 1
UID_NUM="$(id -u "$USER_NAME" 2>/dev/null || true)"
[ -n "$UID_NUM" ] || exit 1

TOKEN_FILE="/run/user/${UID_NUM}/weave-proximity"
[ -f "$TOKEN_FILE" ] || exit 1

# Ensure file is owned by the user and not group/world readable
OWNER="$(stat -c '%u' "$TOKEN_FILE")"
MODE="$(stat -c '%a' "$TOKEN_FILE")"
[ "$OWNER" = "$UID_NUM" ] || exit 1
[ "$MODE" = "600" ] || exit 1

STAMP="$(cut -d: -f2 "$TOKEN_FILE" 2>/dev/null || echo 0)"
NOW="$(date +%s)"
AGE=$((NOW - STAMP))

if [ "$AGE" -ge 0 ] && [ "$AGE" -le 30 ]; then
  exit 0
fi
exit 1
