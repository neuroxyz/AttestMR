# The attestmr binary in a small image. Used for `attestmr serve`, and as
# the sandbox egress proxy (`[sandbox] egress_proxy_image`).
FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p attestmr-cli

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates git \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --uid 10001 --create-home attestmr
COPY --from=build /src/target/release/attestmr /usr/local/bin/attestmr
USER 10001
ENTRYPOINT ["attestmr"]
CMD ["--help"]
