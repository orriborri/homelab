# syntax=docker/dockerfile:1.29@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183
# bookworm to match the distroless debian12 runtime glibc
FROM rust:1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release
# ADD --chmod also sets the mode of a folder it creates (newer BuildKit), which locked out the service user
RUN mkdir -m 0755 /model

FROM gcr.io/distroless/cc-debian12@sha256:e5d81ddde149641e2a9ba55be4545bc125c67de07508b03ba4c22e6eb0ded5aa
COPY --from=build /model /model
# Suggestion model: Google Coral iNat bird classifier converted to float ONNX (Apache-2.0), see model/convert.sh
ADD --chmod=0444 --checksum=sha256:f91dd6e5657db27ba7c921786577fd6933fb46fbb18b1270669e6856fe905693 \
    https://github.com/orriborri/homelab/releases/download/bird-model-v1/bird_float.onnx /model/bird_float.onnx
ADD --chmod=0444 --checksum=sha256:a16108dfe3f8daff015b87a97ab6a17e717b9b1bccd719f6d8f747746d7b9277 \
    https://github.com/orriborri/homelab/releases/download/bird-model-v1/inat_bird_labels.txt /model/inat_bird_labels.txt
COPY --from=build /src/target/release/bird-counter /bird-counter
USER 65532
ENTRYPOINT ["/bird-counter"]
