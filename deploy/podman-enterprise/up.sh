#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${DIR}/../.." && pwd)"

if [[ ! -f "${DIR}/.env" ]]; then
  echo "Missing ${DIR}/.env. Copy .env.example to .env and set secrets first." >&2
  exit 1
fi

set -a
# shellcheck disable=SC1091
source "${DIR}/.env"
set +a

if [[ ! -f "${DIR}/llmgw.toml" ]]; then
  cp "${DIR}/llmgw.toml.example" "${DIR}/llmgw.toml"
fi

if [[ ! -x "${LLMGW_BIN}" && ! -x "${DIR}/${LLMGW_BIN#./}" ]]; then
  echo "Warning: LLMGW_BIN (${LLMGW_BIN}) not found or not executable; pod-mcpgw may fail to start." >&2
fi

LLMGW_BIN_ABS="$(cd "${DIR}" && realpath "${LLMGW_BIN}")"

for net in net-ingress net-app net-data; do
  podman network exists "${net}" || podman network create "${net}" >/dev/null
done

for vol in poc-pg-data poc-scm-data poc-search-data; do
  podman volume exists "${vol}" || podman volume create "${vol}" >/dev/null
done

if ! podman image exists "${DOK3_IMAGE}"; then
  podman build -t "${DOK3_IMAGE}" "${REPO_ROOT}"
fi

# 1. Data Zone: pod-pg (no host port)
podman pod exists pod-pg || podman pod create --name pod-pg --network net-data,net-app >/dev/null
podman container exists pg-db || podman run -d --name pg-db --pod pod-pg \
  -e POSTGRES_DB="${POSTGRES_DB}" \
  -e POSTGRES_USER="${POSTGRES_USER}" \
  -e POSTGRES_PASSWORD="${POSTGRES_PASSWORD}" \
  -v poc-pg-data:/var/lib/postgresql/data:Z \
  docker.io/library/postgres:17-alpine >/dev/null

# 2. App Zone: pod-scm (Forgejo)
podman pod exists pod-scm || podman pod create --name pod-scm --network net-ingress,net-app,net-data -p "${SSH_PORT}:2222" >/dev/null
podman container exists scm-forgejo || podman run -d --name scm-forgejo --pod pod-scm \
  -e FORGEJO__database__DB_TYPE=postgres \
  -e FORGEJO__database__HOST=pod-pg:5432 \
  -e FORGEJO__database__NAME="${POSTGRES_DB}" \
  -e FORGEJO__database__USER="${POSTGRES_USER}" \
  -e FORGEJO__database__PASSWD="${POSTGRES_PASSWORD}" \
  -v poc-scm-data:/var/lib/gitea:Z \
  codeberg.org/forgejo/forgejo:17-rootless >/dev/null

# 3. App Zone: pod-search (dok3search)
podman pod exists pod-search || podman pod create --name pod-search --network net-ingress,net-app,net-data >/dev/null
podman container exists search-app || podman run -d --name search-app --pod pod-search \
  -e DOK3_BIND=0.0.0.0 \
  -e DOK3_PORT=8081 \
  -e DOK3_ALLOW_NON_LOOPBACK_BIND=true \
  -e DOK3_MCP_AUTH_TOKENS="${SEARCH_MCP_KEY}:mcpgw:public" \
  -v poc-search-data:/data:Z \
  "${DOK3_IMAGE}" >/dev/null

# 4. Gateway Zone: pod-mcpgw (LeeYudok/llmgw)
podman pod exists pod-mcpgw || podman pod create --name pod-mcpgw --network net-ingress,net-app >/dev/null
podman container exists mcpgw-app || podman run -d --name mcpgw-app --pod pod-mcpgw \
  -e POC_CLIENT_KEY="${POC_CLIENT_KEY}" \
  -e SEARCH_MCP_KEY="${SEARCH_MCP_KEY}" \
  -v "${LLMGW_BIN_ABS}:/bin/llmgw:ro,Z" \
  -v "${DIR}/llmgw.toml:/etc/llmgw/llmgw.toml:ro,Z" \
  docker.io/library/alpine:3.21 /bin/llmgw -config /etc/llmgw/llmgw.toml serve >/dev/null

# 5. Ingress Zone: pod-nginx (net-ingress only)
podman pod exists pod-nginx || podman pod create --name pod-nginx --network net-ingress -p "${HTTP_PORT}:8080" >/dev/null
podman container exists nginx-app || podman run -d --name nginx-app --pod pod-nginx \
  -v "${DIR}/nginx.conf:/etc/nginx/nginx.conf:ro,Z" \
  docker.io/library/nginx:1.27-alpine >/dev/null

echo "Started 5-Pod enterprise stack on http://localhost:${HTTP_PORT}/"
