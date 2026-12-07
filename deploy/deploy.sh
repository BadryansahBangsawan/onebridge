#!/usr/bin/env bash
# OneBridge release deploy: swap a signed-off release binary on bbserver (systemd)
# or the owner's Mac (LaunchAgent), verify /readyz, roll back on failure.
#
# Usage, from the repository root:
#   ./deploy/deploy.sh bbserver [TAG]    # default TAG: the latest GitHub release
#   ./deploy/deploy.sh mac [TAG]
# The Makefile wraps both (`make deploy-bbserver`, `make deploy-mac`, TAG=v1.2.3).
#
# What it does, in order (PRD §5.13):
#   1. `gh release download` fetches onebridge-<target>.tar.gz + SHA256SUMS.
#   2. Checks the archive against SHA256SUMS before anything touches the host.
#   3. Snapshots the SQLite DB with `sqlite3 VACUUM INTO` into ~/.onebridge/backups
#      (`onebridge` has no `backup` subcommand yet; crates/onebridge/src/cli.rs).
#   4. Keeps the running binary as onebridge.prev, then `mv -f` in the same
#      directory (rename(2), so a running process never hits ETXTBSY).
#   5. Restarts the unit and polls http://127.0.0.1:20140/readyz every second for
#      30 s (180 s on the Mac, for the Keychain prompt). On failure: restore onebridge.prev, restart, print the last 50 log
#      lines and exit non-zero.
#
# First install is manual; this script only swaps binaries.
#
# --- bbserver (Debian, user admin) -----------------------------------------
#   ssh bbserver
#   mkdir -p ~/apps/onebridge ~/.onebridge/backups ~/.onebridge/logs
#   chmod 0700 ~/.onebridge
#   gh release download --pattern 'onebridge-x86_64-unknown-linux-gnu.tar.gz' \
#       --pattern SHA256SUMS --dir /tmp/ob
#   (cd /tmp/ob && sha256sum -c <(grep -F onebridge-x86_64-unknown-linux-gnu.tar.gz SHA256SUMS))
#   tar -xzf /tmp/ob/onebridge-x86_64-unknown-linux-gnu.tar.gz -C ~/apps/onebridge
#   umask 077   # the master key is 32 raw bytes, 0600; only this one copy exists
#   head -c 32 /dev/urandom > ~/apps/onebridge/master.key
#   printf 'ONEBRIDGE_TZ=Asia/Jayapura\nONEBRIDGE_ADMIN_KEY=%s\n' "$(openssl rand -hex 32)" \
#       > ~/apps/onebridge/onebridge.env
#   chmod 0600 ~/apps/onebridge/onebridge.env ~/apps/onebridge/master.key
#   # from the Mac: scp deploy/onebridge.service bbserver:/tmp/ &&
#   #   ssh bbserver 'sudo install -m 0644 /tmp/onebridge.service /etc/systemd/system/'
#   sudo systemctl daemon-reload && sudo systemctl enable --now onebridge
#   curl -fsS 127.0.0.1:20140/readyz
#   # then add onebridge to ~/apps/LAYOUT
#   # Public dashboard: a tunnel ingress rule onebridge.badry.engineer -> http://127.0.0.1:20140
#   # and a proxied CNAME to <tunnel id>.cfargotunnel.com. The admin key guards it; Cloudflare
#   # Access is optional (ONEBRIDGE_CF_ACCESS_TEAM + ONEBRIDGE_CF_ACCESS_AUD, both or neither)
#   # and is not used on bbserver.
#
# --- Mac (LaunchAgent dev.onebridge) ---------------------------------------
#   mkdir -p ~/apps/onebridge ~/.onebridge/logs
#   gh release download --pattern 'onebridge-aarch64-apple-darwin.tar.gz' \
#       --pattern SHA256SUMS --dir /tmp/ob
#   (cd /tmp/ob && shasum -a 256 -c <(grep -F onebridge-aarch64-apple-darwin.tar.gz SHA256SUMS))
#   tar -xzf /tmp/ob/onebridge-aarch64-apple-darwin.tar.gz -C ~/apps/onebridge
#   cp deploy/dev.onebridge.plist ~/Library/LaunchAgents/
#   launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.onebridge.plist
#   curl -fsS 127.0.0.1:20140/readyz
#   # The master key lives in the macOS Keychain (service onebridge), created on
#   # first start; no ONEBRIDGE_MASTER_KEY_FILE needed (owner choice 2026-12-07).
#   # Every new release binary is a new ad-hoc signature, so its first start waits
#   # on a Keychain prompt: approve it with "Always Allow"; `deploy mac` waits 180 s.
#
# Requires: gh (authenticated), curl, tar, ssh (bbserver target only).
# Environment: ONEBRIDGE_DEPLOY_PORT (default 20140), ONEBRIDGE_SSH_HOST
# (default bbserver).

set -Eeuo pipefail

TARGET=${1:-}
TAG=${2:-}
PORT=${ONEBRIDGE_DEPLOY_PORT:-20140}
SSH_HOST=${ONEBRIDGE_SSH_HOST:-bbserver}

usage() {
  cat >&2 <<'EOF'
usage: deploy/deploy.sh bbserver|mac [TAG]
  TAG defaults to the latest GitHub release; `make deploy-bbserver TAG=v1.2.3`
  passes it through. First install is manual: see the header of this script.
EOF
  exit 2
}

fail() {
  printf 'deploy: %s\n' "$*" >&2
  exit 1
}

case "$TARGET" in
  bbserver)
    APP_DIR=/home/admin/apps/onebridge
    HOME_DIR=/home/admin/.onebridge
    TRIPLE=x86_64-unknown-linux-gnu
    ;;
  mac)
    APP_DIR=$HOME/apps/onebridge
    HOME_DIR=$HOME/.onebridge
    case "$(uname -m)" in
      arm64) TRIPLE=aarch64-apple-darwin ;;
      *) fail "only aarch64-apple-darwin is published; $(uname -m) has no artifact" ;;
    esac
    ;;
  *) usage ;;
esac

# Run one shell command on the target host. Strings are built by this script, so
# the paths and the port are already expanded here.
run() {
  if [ "$TARGET" = mac ]; then
    bash -c "$1"
  else
    ssh -o BatchMode=yes "$SSH_HOST" "$1"
  fi
}

restart() {
  if [ "$TARGET" = mac ]; then
    launchctl kickstart -kp "gui/$(id -u)/dev.onebridge"
  else
    ssh -o BatchMode=yes "$SSH_HOST" 'sudo -n systemctl restart onebridge'
  fi
}

dump_logs() {
  echo 'deploy: last 50 log lines' >&2
  if [ "$TARGET" = mac ]; then
    tail -n 50 "$HOME_DIR/logs/onebridge.err.log" "$HOME_DIR/logs/onebridge.log" 1>&2 2>/dev/null || true
  else
    ssh -o BatchMode=yes "$SSH_HOST" 'sudo -n journalctl -u onebridge -n 50 --no-pager' >&2 || true
  fi
}

rollback() {
  echo 'deploy: /readyz did not come back, rolling back to onebridge.prev' >&2
  run "if [ -f '$APP_DIR/onebridge.prev' ]; then mv -f '$APP_DIR/onebridge.prev' '$APP_DIR/onebridge'; fi" || true
  restart || true
  dump_logs
}

# Wait for /readyz: 30 s on bbserver, 180 s on the Mac. On bbserver one SSH session runs the whole loop, so
# a slow link cannot stretch the wait past the deadline.
wait_ready() {
  if [ "$TARGET" = mac ]; then
    # A release binary is ad-hoc signed, so macOS treats each version as a new app and
    # asks before it may read the master key from the Keychain. Startup blocks on that
    # dialog; give the owner time to approve it ("Always Allow").
    echo 'deploy: approve the macOS Keychain prompt for onebridge ("Always Allow") if it appears' >&2
    for _ in $(seq 1 180); do
      if curl -fsS -o /dev/null "http://127.0.0.1:${PORT}/readyz" 2>/dev/null; then
        return 0
      fi
      sleep 1
    done
    return 1
  fi
  # shellcheck disable=SC2016
  ssh -o BatchMode=yes "$SSH_HOST" \
    "i=0; while [ \$i -lt 30 ]; do if curl -fsS -o /dev/null http://127.0.0.1:${PORT}/readyz; then exit 0; fi; i=\$((i + 1)); sleep 1; done; exit 1"
}

preflight() {
  local tool
  for tool in gh curl tar; do
    command -v "$tool" >/dev/null || fail "$tool is not on PATH"
  done
  if [ "$TARGET" = mac ]; then
    command -v launchctl >/dev/null || fail 'launchctl is not available'
  else
    for tool in ssh scp; do
      command -v "$tool" >/dev/null || fail "$tool is not on PATH"
    done
  fi
  run "test -d '$APP_DIR'" ||
    fail "first install not done: $APP_DIR is missing (see the header of $0)"
  if [ "$TARGET" = mac ]; then
    launchctl print "gui/$(id -u)/dev.onebridge" >/dev/null 2>&1 ||
      fail 'LaunchAgent dev.onebridge is not loaded (see the header of this script)'
  else
    ssh -o BatchMode=yes "$SSH_HOST" 'command -v systemctl >/dev/null && systemctl cat onebridge >/dev/null 2>&1' ||
      fail 'onebridge.service is not installed on the target (see the header of this script)'
  fi
}

snapshot_db() {
  local db="$HOME_DIR/onebridge.db"
  local stamp out
  stamp=$(date +%Y%m%d-%H%M%S)
  out="$HOME_DIR/backups/onebridge-$stamp.db"
  if ! run "test -f '$db'"; then
    echo "deploy: no database yet at $db, skipping the snapshot"
    return 0
  fi
  run "command -v sqlite3 >/dev/null" || fail 'sqlite3 is missing on the target; cannot snapshot the database'
  run "mkdir -p '$HOME_DIR/backups'" || fail "cannot create $HOME_DIR/backups"
  run "sqlite3 '$db' \"VACUUM INTO '$out'\"" || fail 'sqlite3 VACUUM INTO failed'
  run "test -s '$out'" || fail "snapshot missing or empty: $out"
  echo "deploy: db snapshot at $out"
}

install_binary() {
  local newbin=$1
  if [ "$TARGET" = mac ]; then
    install -m 0755 "$newbin" "$APP_DIR/onebridge.new"
  else
    scp -q -o BatchMode=yes "$newbin" "$SSH_HOST:$APP_DIR/onebridge.new" ||
      fail 'copying the new binary to the target failed'
    run "chmod 0755 '$APP_DIR/onebridge.new'"
  fi
  # A wrong-architecture or truncated binary fails here, before the swap.
  run "'$APP_DIR/onebridge.new' --version" >/dev/null ||
    fail 'the new binary does not run on the target'
  run "if [ -f '$APP_DIR/onebridge' ]; then cp -p '$APP_DIR/onebridge' '$APP_DIR/onebridge.prev'; fi &&
       mv -f '$APP_DIR/onebridge.new' '$APP_DIR/onebridge'" ||
    fail 'swapping the binary failed'
}

TMP_DIR=$(mktemp -d)
NEEDS_ROLLBACK=0
cleanup() {
  local rc=$?
  trap - EXIT
  if [ "$NEEDS_ROLLBACK" = 1 ]; then
    rollback
    rc=1
  fi
  rm -rf "$TMP_DIR"
  exit "$rc"
}
trap cleanup EXIT

preflight

repo=$(gh repo view --json nameWithOwner -q .nameWithOwner 2>/dev/null) ||
  fail 'run this script inside the OneBridge repository (gh repo view failed)'
artifact="onebridge-$TRIPLE.tar.gz"

echo "deploy: downloading $artifact (${TAG:-latest release}) for $TARGET"
if [ -z "$TAG" ] || [ "$TAG" = latest ]; then
  gh release download --repo "$repo" --pattern "$artifact" --pattern SHA256SUMS --dir "$TMP_DIR"
else
  gh release download "$TAG" --repo "$repo" --pattern "$artifact" --pattern SHA256SUMS --dir "$TMP_DIR"
fi
[ -s "$TMP_DIR/$artifact" ] || fail "release asset $artifact is missing"
[ -s "$TMP_DIR/SHA256SUMS" ] || fail 'SHA256SUMS is missing from the release'

grep -F "  $artifact" "$TMP_DIR/SHA256SUMS" | head -n 1 >"$TMP_DIR/verify.sums"
[ -s "$TMP_DIR/verify.sums" ] || fail "$artifact is not listed in SHA256SUMS"
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && sha256sum -c verify.sums) || fail 'checksum mismatch'
else
  (cd "$TMP_DIR" && shasum -a 256 -c verify.sums) || fail 'checksum mismatch'
fi

mkdir "$TMP_DIR/extract"
tar -xzf "$TMP_DIR/$artifact" -C "$TMP_DIR/extract" ||
  fail "cannot extract $artifact"
newbin="$TMP_DIR/extract/onebridge"
[ -x "$newbin" ] || fail "$artifact does not contain an executable onebridge"

snapshot_db
install_binary "$newbin"
NEEDS_ROLLBACK=1

echo "deploy: restarting $TARGET"
restart || fail 'the restart command failed'
if wait_ready; then
  NEEDS_ROLLBACK=0
  echo "deploy: /readyz is up; $(run "'$APP_DIR/onebridge' --version") is live on $TARGET"
else
  fail '/readyz did not report ready in time'
fi
