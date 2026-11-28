#!/usr/bin/env bash
set -euo pipefail

PURGE=false
if [[ "${1:-}" == "--purge" ]]; then
  PURGE=true
fi

for pod in pod-nginx pod-mcpgw pod-search pod-scm pod-pg; do
  if podman pod exists "${pod}"; then
    podman pod rm -f "${pod}" >/dev/null
  fi
done

if [[ "${PURGE}" == "true" ]]; then
  for net in net-ingress net-app net-data; do
    podman network rm "${net}" >/dev/null 2>&1 || true
  done
  for vol in poc-pg-data poc-scm-data poc-search-data; do
    podman volume rm "${vol}" >/dev/null 2>&1 || true
  done
fi

echo "Stopped 5-Pod enterprise stack (purge=${PURGE})."
