# The server alone on Alpine, without root. See docker-compose.yml.
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked

FROM alpine:3
RUN adduser -D -H -u 10001 xenon-live && install -d -o xenon-live -g xenon-live -m 0700 /data
COPY --from=build /build/target/release/xenon-live /usr/local/bin/
USER xenon-live
# All addresses of the container. Publish the port on the loopback address of the host only:
# the server believes the X-Forwarded-For header of whoever reaches it.
ENV XENON_LIVE_LISTEN=0.0.0.0:3078 XENON_LIVE_DB=/data/xenon-live.db
VOLUME /data
EXPOSE 3078
HEALTHCHECK --start-period=5s CMD wget -qO /dev/null http://127.0.0.1:3078/health
ENTRYPOINT ["xenon-live"]
