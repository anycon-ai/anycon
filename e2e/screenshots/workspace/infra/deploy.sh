#!/usr/bin/env bash
set -euo pipefail

env="${1:?usage: deploy.sh <staging|production>}"
file="compose/${env}.yml"

docker compose -f "$file" pull
docker compose -f "$file" run --rm billing-service python -m billing.migrate
docker compose -f "$file" up -d --remove-orphans
