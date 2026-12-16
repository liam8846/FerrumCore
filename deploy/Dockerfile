FROM scratch AS payload
COPY --chmod=0555 ferrumcore-server /app/server
COPY --chmod=0444 default.toml /app/config/default.toml

FROM cgr.dev/chainguard/glibc-dynamic@sha256:a6de5304f0918018c49bb04bc21f39e6ca8495b5dca2db3a4afe2ae85b466763
COPY --from=payload /app /app
WORKDIR /app
USER 65532:65532
STOPSIGNAL SIGTERM
ENTRYPOINT ["/app/server"]
