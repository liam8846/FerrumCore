FROM caddy:2.11.9-builder@sha256:409a9e515de42fb07fda78ac23b0c37f75d6a039858c399cad3de5c1c97eeeeb AS builder
RUN xcaddy build v2.11.9 --output /usr/bin/caddy \
    --with github.com/mholt/caddy-ratelimit@v0.1.1-0.20260612195517-5625512f24f6

FROM caddy:2.11.9@sha256:ba5419d52b77fc3e52d78418342ed27f009d9d36dbae790d12a5dfbbde1b4ab7
COPY --from=builder /usr/bin/caddy /usr/bin/caddy
COPY Caddyfile /etc/caddy/Caddyfile
RUN --network=none caddy list-modules --versions | grep -Fx 'http.handlers.rate_limit v0.1.1-0.20260612195517-5625512f24f6' \
    && caddy validate --config /etc/caddy/Caddyfile
