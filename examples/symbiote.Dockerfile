FROM e2bdev/base:latest
USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential \
    && rm -rf /var/lib/apt/lists/*
RUN curl -fsSLo /tmp/bun.zip https://github.com/oven-sh/bun/releases/download/bun-v1.5.0/bun-linux-x64.zip \
    && echo "a88270d43012c3dd0bf41f1977af753851c383b179c889ae1dba822c43533b8e  /tmp/bun.zip" | sha256sum -c \
    && python3 -m zipfile -e /tmp/bun.zip /tmp \
    && install -m 755 /tmp/bun-linux-x64/bun /usr/local/bin/bun
USER user
RUN curl -fsSLo /tmp/rustup-init https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init \
    && echo "dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13  /tmp/rustup-init" | sha256sum -c \
    && chmod 700 /tmp/rustup-init \
    && /tmp/rustup-init -y --profile minimal --default-toolchain 1.92.0 -c clippy -c rustfmt \
    && printf '[build]\ntarget-dir = "/home/user/target"\n' > /home/user/.cargo/config.toml
COPY Cargo.toml Cargo.lock /home/user/seed/
COPY crates /home/user/seed/crates
COPY src /home/user/seed/src
COPY tests /home/user/seed/tests
USER root
RUN chown -R user:user /home/user && ln -s /home/user/.cargo/bin/* /usr/local/bin/
USER user
WORKDIR /home/user/seed
RUN cargo clippy --quiet --locked --workspace --all-targets \
    && cargo test --quiet --locked --workspace --no-run \
    && for c in crates/*; do cargo test --quiet --locked --no-run --manifest-path "$c/Cargo.toml" || exit 1; done \
    && cargo clean -p symbiote -p symbiote-app -p symbiote-core -p symbiote-engine -p symbiote-providers -p symbiote-simulation
WORKDIR /home/user
RUN rm -rf /home/user/seed
