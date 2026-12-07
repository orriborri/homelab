# bookworm to match the distroless debian12 runtime glibc
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release

FROM gcr.io/distroless/cc-debian12
COPY --from=build /src/target/release/bird-counter /bird-counter
USER 65532
ENTRYPOINT ["/bird-counter"]
