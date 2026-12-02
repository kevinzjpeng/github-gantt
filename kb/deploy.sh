#!/bin/bash
# Knowledge Base deployment.
#
# Run it from either side of the wire:
#   ./deploy.sh              from the dev machine: push main to GitHub, pull on the host, then deploy there
#   ./deploy.sh --on-host    on the host only (the dev-machine pass calls this automatically)
#
# Two facts drive this script. Code reaches the host only through GitHub: the
# host is a git checkout (the monorepo clone, with $PROJECT_DIR a symlink to its
# kb/ subdir), and nothing is rsynced any more. The service is a systemd *user*
# unit on KB_SERVICE_PORT, and its Feishu credentials live in ~/.config/kb/kb.env
# so no secret is ever written into this repository.

set -euo pipefail

DEPLOY_SSH_HOST="${DEPLOY_SSH_HOST:-bbot@xian}"
DEPLOY_SSH_PORT="${DEPLOY_SSH_PORT:-46504}"
PROJECT_DIR="${PROJECT_DIR:-/home/bbot/projects/kb}"
HOST_REPO_DIR="${HOST_REPO_DIR:-/home/bbot/projects/management}"
SERVICE_NAME="kb"
BACKUP_TIMER="kb-backup.timer"
KB_SERVICE_PORT="${KB_SERVICE_PORT:-46000}"
PUBLIC_URL="${PUBLIC_URL:-https://kb.techxartisan.com}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UNIT_DIR="$HOME/.config/systemd/user"
UNIT_FILE="$UNIT_DIR/$SERVICE_NAME.service"
ENV_FILE="$HOME/.config/kb/kb.env"

SSH=(-p "$DEPLOY_SSH_PORT" -o BatchMode=yes -o ConnectTimeout=15
     -o ControlMaster=auto -o "ControlPath=$HOME/.ssh/cm-kb-deploy-%r@%h:%p"
     -o ControlPersist=300)

log() { echo "[deploy] $*"; }
die() { echo "[deploy] ERROR: $*" >&2; exit 1; }

require_credential() {
    local key="$1"
    grep -qE "^${key}=..*" "$ENV_FILE" \
        || die "$ENV_FILE has no usable $key; fill it in and re-run"
}

sync_to_host() {
    git -C "$SCRIPT_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
        || die "$SCRIPT_DIR is not inside a git checkout; code reaches the host only via GitHub"
    [ -z "$(git -C "$SCRIPT_DIR" status --porcelain)" ] \
        || die "uncommitted changes in the repo; commit before deploying"
    log "pushing main to GitHub"
    local attempt=1 max_attempts=3
    while [ $attempt -le $max_attempts ]; do
        if git -C "$SCRIPT_DIR" push origin main; then
            break
        fi
        if [ $attempt -ge $max_attempts ]; then
            die "git push failed after $max_attempts attempts"
        fi
        log "git push failed (attempt $attempt/$max_attempts), retrying in 3s..."
        sleep 3
        attempt=$((attempt + 1))
    done
    log "pulling on $DEPLOY_SSH_HOST:$HOST_REPO_DIR"
    # Ensure HTTP/1.1 is set (HTTP/2 sometimes stalls on GitHub) and retry on transient failures
    ssh "${SSH[@]}" "$DEPLOY_SSH_HOST" "git -C $HOST_REPO_DIR config http.version HTTP/1.1"
    attempt=1
    while [ $attempt -le $max_attempts ]; do
        if ssh "${SSH[@]}" "$DEPLOY_SSH_HOST" "git -C $HOST_REPO_DIR pull --ff-only"; then
            break
        fi
        if [ $attempt -ge $max_attempts ]; then
            die "git pull failed after $max_attempts attempts"
        fi
        log "git pull failed (attempt $attempt/$max_attempts), retrying in 3s..."
        sleep 3
        attempt=$((attempt + 1))
    done
    log "handing over to the host"
    ssh "${SSH[@]}" "$DEPLOY_SSH_HOST" "bash $PROJECT_DIR/deploy.sh --on-host"
}

preflight() {
    if [ -f "$HOME/.cargo/env" ]; then
        . "$HOME/.cargo/env"
    fi
    command -v cargo >/dev/null 2>&1 || die "cargo not found in PATH (looked for ~/.cargo/env)"
    command -v python3 >/dev/null 2>&1 || die "python3 not found, needed for the database snapshot"
    [ -f "$PROJECT_DIR/Cargo.toml" ] || die "no Cargo.toml in $PROJECT_DIR"
}

build_binary() {
    log "building release binary"
    cargo build --release --manifest-path "$PROJECT_DIR/Cargo.toml"
}

install_environment_file() {
    mkdir -p "$(dirname "$ENV_FILE")"
    chmod 700 "$(dirname "$ENV_FILE")"

    if [ -f "$ENV_FILE" ]; then
        log "keeping existing $ENV_FILE"
    elif [ -f "$UNIT_FILE" ] && grep -q '^Environment=FEISHU_APP_SECRET=' "$UNIT_FILE"; then
        log "moving inline credentials out of $UNIT_FILE"
        (
            umask 077
            grep -oE '^Environment=(KB_PORT|FEISHU_APP_ID|FEISHU_APP_SECRET|FEISHU_REDIRECT_URI)=.*' \
                "$UNIT_FILE" | sed -E 's/^Environment=//' >"$ENV_FILE"
        )
    else
        (
            umask 077
            printf 'KB_PORT=%s\nFEISHU_APP_ID=\nFEISHU_APP_SECRET=\nFEISHU_REDIRECT_URI=%s/auth/feishu/callback\n' \
                "$KB_SERVICE_PORT" "$PUBLIC_URL" >"$ENV_FILE"
        )
        die "created $ENV_FILE with empty credentials; fill it in and re-run"
    fi

    if grep -qE '^(FEISHU_APP_ID|FEISHU_APP_SECRET)=your_app' "$ENV_FILE"; then
        die "$ENV_FILE still holds placeholder credentials"
    fi
    require_credential FEISHU_APP_ID
    require_credential FEISHU_APP_SECRET
    require_credential FEISHU_REDIRECT_URI
}

write_unit() {
    cat >"$UNIT_FILE.new" <<EOF
[Unit]
Description=Knowledge Base Website
After=network.target

[Service]
Type=simple
WorkingDirectory=$PROJECT_DIR
EnvironmentFile=$ENV_FILE
Environment=KB_PORT=$KB_SERVICE_PORT
ExecStart=$PROJECT_DIR/target/release/$SERVICE_NAME
Restart=on-failure
RestartSec=5
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=default.target
EOF

    if [ -f "$UNIT_FILE" ] && ! cmp -s "$UNIT_FILE.new" "$UNIT_FILE"; then
        cp "$UNIT_FILE" "$UNIT_FILE.prev"
        log "unit changed, previous copy kept as $UNIT_FILE.prev"
    fi
    mv "$UNIT_FILE.new" "$UNIT_FILE"
}

install_units() {
    mkdir -p "$UNIT_DIR"
    write_unit
    cp "$SCRIPT_DIR/kb-backup.service" "$SCRIPT_DIR/$BACKUP_TIMER" "$UNIT_DIR/"
    systemctl --user daemon-reload
    systemctl --user enable "$SERVICE_NAME" >/dev/null
    systemctl --user enable --now "$BACKUP_TIMER" >/dev/null
}

snapshot_database() {
    [ -f "$PROJECT_DIR/kb.db" ] || { log "no kb.db yet, skipping snapshot"; return; }
    mkdir -p "$PROJECT_DIR/backups"
    SNAPSHOT="$PROJECT_DIR/backups/kb.pre-deploy-$(date +%Y%m%d_%H%M%S).db"
    python3 - "$PROJECT_DIR/kb.db" "$SNAPSHOT" <<'PY'
import sqlite3, sys
src = sqlite3.connect(sys.argv[1])
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close()
src.close()
PY
    log "snapshot $SNAPSHOT ($(stat -c %s "$SNAPSHOT") bytes)"
}

restart_service() {
    log "restarting $SERVICE_NAME"
    systemctl --user restart "$SERVICE_NAME"
}

verify() {
    systemctl --user is-active --quiet "$SERVICE_NAME" \
        || { journalctl --user -u "$SERVICE_NAME" --no-pager -n 30; die "service is not active"; }

    local login_code auth_target
    login_code="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$KB_SERVICE_PORT/login")"
    [ "$login_code" = 200 ] || die "/login returned $login_code instead of 200"

    auth_target="$(curl -s -o /dev/null -w '%{redirect_url}' "http://127.0.0.1:$KB_SERVICE_PORT/auth/feishu")"
    case "$auth_target" in
        *open.feishu.cn*) ;;
        *) die "Feishu login did not redirect; check credentials in $ENV_FILE" ;;
    esac

    log "service active on port $KB_SERVICE_PORT, Feishu login redirects correctly"
    journalctl --user -u "$SERVICE_NAME" --no-pager -n 6 | sed 's/^/[deploy] journal: /'

    if [ "$(loginctl show-user "$(id -un)" --property=Linger | cut -d= -f2)" = "no" ]; then
        log "Linger is off: run 'sudo loginctl enable-linger $(id -un)' so the site survives a reboot"
    fi
    log "public URL: $PUBLIC_URL"
    if [ -n "${SNAPSHOT:-}" ]; then
        log "rollback: cp $SNAPSHOT $PROJECT_DIR/kb.db && systemctl --user restart $SERVICE_NAME"
    fi
}

deploy_on_host() {
    log "deploying on $(hostname):$PROJECT_DIR"
    preflight
    build_binary
    install_environment_file
    snapshot_database
    install_units
    restart_service
    verify
}

if [ "${1:-}" = "--on-host" ] || [ "$SCRIPT_DIR" = "$PROJECT_DIR" ]; then
    deploy_on_host
else
    sync_to_host
fi
