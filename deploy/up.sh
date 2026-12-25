#!/bin/sh
set -eu

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$project_dir"
command -v docker >/dev/null 2>&1 || { echo 'Docker is required.' >&2; exit 1; }
docker compose version >/dev/null
docker info >/dev/null 2>&1 || { echo 'Docker daemon is not running or is inaccessible.' >&2; exit 1; }
command -v openssl >/dev/null 2>&1 || { echo 'OpenSSL is required to initialize secrets.' >&2; exit 1; }
test -f third_party/remote-control/Cargo.toml || {
  echo 'Initialize the rc submodule: git submodule update --init --recursive' >&2
  exit 1
}

umask 077
secrets_dir=${AIDESK_SECRETS_DIR:-"$project_dir/.deploy/secrets"}
mkdir -p "$secrets_dir"
chmod 700 "$secrets_dir"
for name in root_password database_password admin_password; do
  if ! test -e "$secrets_dir/$name"; then
    openssl rand -hex 32 > "$secrets_dir/$name"
  fi
  test -s "$secrets_dir/$name" || { echo "Empty secret file: $name" >&2; exit 1; }
done
if ! test -e "$secrets_dir/database_url"; then
  database_password=$(cat "$secrets_dir/database_password")
  # Generated passwords are URL-safe hex. Refuse manually edited values rather
  # than emitting a misleading URL or silently changing a database credential.
  case "$database_password" in *[!0-9a-f]*|'') echo 'database_password must be lowercase hex.' >&2; exit 1;; esac
  printf 'mysql://aidesk:%s@mysql:3306/aidesk\n' "$database_password" > "$secrets_dir/database_url"
fi
# File-backed Compose secrets preserve host ownership. The private parent
# directory protects them on the host; granted non-root containers can read them.
chmod 644 "$secrets_dir/root_password" "$secrets_dir/database_password" "$secrets_dir/admin_password" "$secrets_dir/database_url"
export AIDESK_SECRETS_DIR="$secrets_dir"
docker compose up -d --build --wait --wait-timeout 180
printf '\nAIDesk is ready. Open http://localhost:%s/admin/ on the server.\n' "${AIDESK_HTTP_PORT:-8080}"
printf 'Administrator: %s\nPassword file: %s/admin_password\n' "${AIDESK_ADMIN_USERNAME:-operator}" "$secrets_dir"
