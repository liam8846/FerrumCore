#!/bin/sh
set -eu

caddy version
caddy list-modules --versions | grep '^http.handlers.rate_limit '
caddy fmt --diff /etc/caddy/Caddyfile >/tmp/format || { cat /tmp/format; exit 1; }

cat >/tmp/backend <<'EOF'
{
	admin off
	auto_https off
}
:3000 {
	log {
		output file /tmp/access.json
		format json
	}
	@ready {
		path /health/ready
		host localhost
	}
	respond @ready 200
	@preflight {
		path /api/*
		method OPTIONS
		header Access-Control-Request-Method POST
		header Origin https://app.example.com
	}
	respond @preflight 204
	respond /api/* "{http.request.header.X-Forwarded-For} {http.request.header.X-Forwarded-Proto} {hostport}" 200
	respond 400
}
EOF

caddy run --config /tmp/backend --adapter caddyfile >/tmp/backend.log 2>&1 &
backend=$!
for i in $(seq 1 50); do
	grep -q 'serving initial configuration' /tmp/backend.log && break
	sleep 0.1
done
curl -fsS --max-time 3 http://localhost:3000/health/ready
caddy run --config /etc/caddy/Caddyfile >/tmp/edge.log 2>&1 &
ca=/data/caddy/pki/authorities/local/root.crt
for i in $(seq 1 50); do
	test -f "$ca" && grep -q 'serving initial configuration' /tmp/edge.log && break
	sleep 0.1
done
test -f "$ca" && grep -q 'serving initial configuration' /tmp/edge.log || { cat /tmp/edge.log; exit 1; }

request() {
	code=$(curl -sS --max-time 4 --cacert "$ca" --resolve localhost:443:127.0.0.1 \
		--interface "$1" -X "${4:-GET}" -H "X-Forwarded-For: 192.0.2.${5:-77}" \
		-H 'X-Forwarded-Proto: http' -H 'Origin: https://app.example.com' \
		-H 'Access-Control-Request-Method: POST' -o /tmp/body -D /tmp/headers \
		-w '%{http_code}' "https://localhost$2")
	test "$code" = "$3" || { echo "$1 $2 預期 $3，收到 $code"; exit 1; }
	if grep -qi '^server:' /tmp/headers; then exit 1; fi
}

a=127.0.0.1
b=127.0.0.2
for path in /health/ready /health/startup /health/live /unknown; do
	request "$a" "$path" 404
done
request "$a" /api/echo 204 OPTIONS
for i in $(seq 1 31); do
	request "$a" /api/echo 200 GET "$i"
	test "$(cat /tmp/body)" = "$a https localhost"
done
request "$a" /api/blocked 429
grep -qi '^retry-after: 1[[:space:]]*$' /tmp/headers
problem_headers() {
	grep -qi '^content-type: application/problem+json' /tmp/headers
	grep -qi '^cache-control: no-store' /tmp/headers
	grep -qi '^strict-transport-security:' /tmp/headers
	grep -qi '^x-content-type-options: nosniff' /tmp/headers
	grep -qi '^x-frame-options: DENY' /tmp/headers
	grep -qi '^referrer-policy: no-referrer' /tmp/headers
}
problem_headers
grep -Eq '"type":"urn:ferrum:problem:http.rate_limited","title":"[^"]+","status":429,"code":"http.rate_limited","trace_id":"[a-f0-9-]{36}"' /tmp/body
request "$a" /api/blocked 429 OPTIONS
request "$b" /api/echo 200
test "$(cat /tmp/body)" = "$b https localhost"
request "$a" /health/ready 404
sleep 1
request "$a" /api/echo 200
grep -q 'rate limit exceeded' /tmp/edge.log
test "$(grep -c '/api/echo' /tmp/access.json)" -eq 34
if grep -q 'remote_ip' /tmp/edge.log || grep -q '/api/blocked' /tmp/access.json; then exit 1; fi
test "$(grep -c '/health/ready' /tmp/access.json)" -ge 2
echo '通過 HTTPS、來源隔離、轉送標頭、預檢、探針封鎖、429 與視窗恢復驗證'

upstream_error() {
	request "$b" /api/echo "$1"
	problem_headers
	grep -Eq '^\{"type":"urn:ferrum:problem:http.upstream_failed","title":"[^"]+","status":'"$1"',"code":"http.upstream_failed","trace_id":"[a-f0-9-]{36}"\}$' /tmp/body
	if grep -qi '^set-cookie:' /tmp/headers; then exit 1; fi
}

kill -TERM "$backend"
wait "$backend" || true
upstream_error 502
sleep 11
upstream_error 503
echo '通過上游中斷與健康檢查失敗的錯誤契約驗證'
