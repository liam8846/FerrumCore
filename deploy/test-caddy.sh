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
	handle /api/slow {
		reverse_proxy 127.0.0.1:3100
	}
	header /api/problem Content-Type application/problem+json
	header /api/problem Cache-Control no-store
	respond /api/problem `{"type":"urn:ferrum:problem:test.denied","title":"拒絕","status":400,"code":"test.denied","trace_id":"0123456789abcdef0123456789abcdef"}` 400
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
sed '/^{$FERRUM_DOMAIN:localhost} {/a\
	handle /invalid {\
		error 400\
	}' /etc/caddy/Caddyfile >/tmp/edge
caddy run --config /tmp/edge --adapter caddyfile >/tmp/edge.log 2>&1 &
ca=/data/caddy/pki/authorities/local/root.crt
for i in $(seq 1 50); do
	test -f "$ca" && grep -q 'serving initial configuration' /tmp/edge.log && break
	sleep 0.1
done
test -f "$ca" && grep -q 'serving initial configuration' /tmp/edge.log || { cat /tmp/edge.log; exit 1; }

request() {
	code=$(curl -sS --max-time "${6:-4}" --cacert "$ca" --resolve localhost:443:127.0.0.1 \
		--interface "$1" -X "${4:-GET}" -H "X-Forwarded-For: 192.0.2.${5:-77}" \
		-H 'X-Forwarded-Proto: http' -H 'Origin: https://app.example.com' \
		-H 'Access-Control-Request-Method: POST' -o /tmp/body -D /tmp/headers \
		-w '%{http_code}' "https://localhost$2")
	test "$code" = "$3" || { echo "$1 $2 預期 $3，收到 $code"; exit 1; }
	if grep -qi '^server:' /tmp/headers; then exit 1; fi
}

problem_headers() {
	grep -qi '^content-type: application/problem+json' /tmp/headers
	grep -qi '^cache-control: no-store' /tmp/headers
	grep -qi '^strict-transport-security:' /tmp/headers
	grep -qi '^x-content-type-options: nosniff' /tmp/headers
	grep -qi '^x-frame-options: DENY' /tmp/headers
	grep -qi '^referrer-policy: no-referrer' /tmp/headers
	grep -qi '^permissions-policy:' /tmp/headers
	grep -qi '^content-security-policy:' /tmp/headers
	if grep -Eqi '^(server|set-cookie):' /tmp/headers; then exit 1; fi
}

problem() {
	problem_headers
	grep -Fq '"code":"'"$2"'"' /tmp/body
	grep -Eq '^\{"type":"urn:ferrum:problem:'"$2"'","title":"[^"]+","status":'"$1"',"code":"'"$2"'","trace_id":"[a-f0-9-]{36}"\}$' /tmp/body
}

a=127.0.0.1
b=127.0.0.2
for path in /health/ready /health/startup /health/live /unknown; do
	request "$a" "$path" 404
	problem 404 http.not_found
done
request "$b" /invalid 400
problem 400 http.invalid_request
sleep 16 | nc -l -p 3100 >/tmp/stalled &
sleep 0.2
request "$b" /api/slow 504 GET 77 14
problem 504 http.upstream_failed
request "$b" /api/problem 400
problem_headers
grep -Fqx '{"type":"urn:ferrum:problem:test.denied","title":"拒絕","status":400,"code":"test.denied","trace_id":"0123456789abcdef0123456789abcdef"}' /tmp/body
head -c 16001 /dev/zero >/tmp/large
code=$(curl -sS --max-time 5 --cacert "$ca" --resolve localhost:443:127.0.0.1 \
	--interface "$b" --data-binary @/tmp/large -o /tmp/body -D /tmp/headers \
	-w '%{http_code}' https://localhost/api/large)
test "$code" = 413 || { echo "預期 413，收到 $code"; exit 1; }
problem 413 http.body_too_large
echo '通過 400、404、413、504 錯誤路由及後端錯誤透傳驗證'
request "$a" /api/echo 204 OPTIONS
for i in $(seq 1 31); do
	request "$a" /api/echo 200 GET "$i"
	test "$(cat /tmp/body)" = "$a https localhost"
done
request "$a" /api/blocked 429
grep -qi '^retry-after: 1[[:space:]]*$' /tmp/headers
problem 429 http.rate_limited
request "$a" /api/blocked 429 OPTIONS
problem 429 http.rate_limited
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
	problem "$1" http.upstream_failed
}

kill -TERM "$backend"
wait "$backend" || true
upstream_error 502
sleep 11
upstream_error 503
echo '通過上游中斷與健康檢查失敗的錯誤契約驗證'
