# syntax=docker/dockerfile:1
# The Rustfin image: the program CI already built and a pinned FFmpeg, on plain Debian. The last stage only copies, so ARM needs no emulation.
FROM --platform=$BUILDPLATFORM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS prep
ARG TARGETARCH
COPY dist/ /dist/
# 1777, so any user chosen with `--user` can write to a fresh named volume.
RUN install -d -m 1777 /out/config /out/cache /out/transcode \
 && install -D -m 755 -t /out/usr/local/bin "/dist/ffmpeg-$TARGETARCH/ffmpeg" "/dist/ffmpeg-$TARGETARCH/ffprobe" \
 && install -D -m 644 -t /out/usr/share/doc/ffmpeg "/dist/ffmpeg-$TARGETARCH/LICENSE.txt" "/dist/ffmpeg-$TARGETARCH/SOURCE.txt" \
 && install -D -m 755 "/dist/rustfin-$TARGETARCH" /out/usr/local/bin/rustfin
# The list of certificates to trust, for looking for updates over HTTPS. It is the same for every processor.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && install -D -m 644 /etc/ssl/certs/ca-certificates.crt /out/etc/ssl/certs/ca-certificates.crt

FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.source="https://github.com/rustfin/rustfin" org.opencontainers.image.licenses="AGPL-3.0-only"
COPY --from=prep /out/ /
ENV RUSTFIN_FOLDERS__CONFIG=/config RUSTFIN_FOLDERS__CACHE=/cache RUSTFIN_FOLDERS__TRANSCODE=/transcode
USER 1000:1000
EXPOSE 8420 8421
HEALTHCHECK --interval=30s --timeout=6s --start-period=60s --start-interval=1s CMD ["rustfin", "health"]
ENTRYPOINT ["rustfin"]
