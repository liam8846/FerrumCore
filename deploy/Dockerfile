FROM scratch AS payload
COPY --chmod=0555 ferrumcore-server /app/server
WORKDIR /app/config
COPY --chmod=0444 default.toml /app/config/default.toml

FROM cgr.dev/chainguard/static@sha256:9616212efb30553fb3426d2ce6dc82ff0c0199b209052683a76401331b654b80
COPY --from=payload /app /app
WORKDIR /app
USER 65532:65532
STOPSIGNAL SIGTERM
ENTRYPOINT ["/app/server"]
