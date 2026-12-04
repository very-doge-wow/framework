FROM ghcr.io/openhands/agent-canvas@sha256:7daae99bf1569bf8a859b96eba969f490c48da87c9108024c96ffdd7865116eb

USER root

WORKDIR /opt

COPY rust-toolchain.toml /tmp/rust-toolchain.toml
COPY scripts/ .
COPY vcpkg.json .

RUN sed -i \
      -e 's|http://snapshot\.debian\.org/archive/debian-security/[^ ]*|http://deb.debian.org/debian-security|g' \
      -e 's|http://snapshot\.debian\.org/archive/debian/[^ ]*|http://deb.debian.org/debian|g' \
      /etc/apt/sources.list.d/*.sources /etc/apt/sources.list 2>/dev/null || true \
 && apt-get update && apt-get install -y --no-install-recommends \
      build-essential git nasm pkg-config clang libclang-dev patchelf curl \
      cmake ninja-build zip unzip tar \
      libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxrandr-dev \
      libxi-dev libxcursor-dev libgl1-mesa-dev \
 && rm -rf /var/lib/apt/lists/*

# Switch to the agent's user BEFORE installing rust,
# so CARGO_HOME ends up in /home/openhands/.cargo with correct ownership.
USER openhands
ENV PATH="/home/openhands/.cargo/bin:${PATH}"

RUN curl https://sh.rustup.rs -sSf | sh -s -- -y \
      --default-toolchain stable \
      --profile minimal \
      --component clippy \
      --component rustfmt \
    && cargo --version \
    && rustc --version

RUN TOOLCHAIN=$(awk -F'"' '/^channel/ {print $2; exit}' /tmp/rust-toolchain.toml) \
    && rustup toolchain install "$TOOLCHAIN" \
    && rustup default "$TOOLCHAIN" \
    && rustc --version && cargo --version

RUN ./scripts/vcpkg-install.sh

USER openhands
