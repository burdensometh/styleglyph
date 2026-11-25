FROM rust:1.83-slim
WORKDIR /workspace/styleglyph
COPY . .
RUN cargo test --all-targets
CMD ["cargo", "run", "--quiet", "--", "demo", "samples/mixed.txt"]
