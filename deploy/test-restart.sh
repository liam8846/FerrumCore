#!/bin/sh
set -eu

project="ferrum-restart-$(date +%s)-$$"
export COMPOSE_DISABLE_ENV_FILE=1
export TEST_IMAGE=${1:-ferrumcore-caddy:local}
compose() {
	docker compose -p "$project" -f deploy/compose.restart.yaml -f - "$@" <<'EOF'
services:
  server:
    image: ${TEST_IMAGE}
    pull_policy: never
    network_mode: none
    entrypoint: ["/bin/sh", "-ec"]
    command:
      - |
        echo attempt >> /tmp/attempts
        test "$$(wc -l < /tmp/attempts)" -ge 3
EOF
}

trap 'compose down -v' EXIT
compose up -d
id=$(compose ps -aq server)
test -n "$id"
test "$(docker inspect -f '{{.HostConfig.RestartPolicy.Name}}:{{.HostConfig.RestartPolicy.MaximumRetryCount}}' "$id")" = on-failure:5
for i in $(seq 1 60); do
	state=$(docker inspect -f '{{.State.Status}}:{{.State.ExitCode}}:{{.RestartCount}}' "$id")
	test "$state" = exited:0:2 && break
	sleep 0.25
done
test "$state" = exited:0:2
echo '通過容器重啟次數上限設定、失敗自動重啟與正常退出驗證'
