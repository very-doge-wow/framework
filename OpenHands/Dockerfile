FROM ghcr.io/openhands/agent-canvas@sha256:7daae99bf1569bf8a859b96eba969f490c48da87c9108024c96ffdd7865116eb

# Build from the repository root:
#   docker build -f OpenHands/Dockerfile -t openhands-custom-image .
# The image must be built for the architecture it runs on (the vcpkg triplet is
# detected from the build machine); use --platform to build for another one.

USER root

# Pipelining is off and downloads are retried: some networks/proxies corrupt
# pipelined apt downloads ("Hash Sum mismatch").
RUN sed -i \
      -e 's|http://snapshot\.debian\.org/archive/debian-security/[^ ]*|http://deb.debian.org/debian-security|g' \
      -e 's|http://snapshot\.debian\.org/archive/debian/[^ ]*|http://deb.debian.org/debian|g' \
      /etc/apt/sources.list.d/*.sources /etc/apt/sources.list 2>/dev/null || true \
 && printf 'Acquire::http::Pipeline-Depth "0";\nAcquire::Retries "5";\n' > /etc/apt/apt.conf.d/99-robust-downloads \
 && apt-get update \
 && for attempt in 1 2 3; do \
      apt-get install -y --no-install-recommends --fix-missing \
        build-essential git nasm pkg-config clang libclang-dev patchelf curl ca-certificates \
        cmake ninja-build zip unzip tar autoconf automake libtool \
        libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxrandr-dev \
        libxi-dev libxcursor-dev libgl1-mesa-dev \
      && break; \
      [ "$attempt" = 3 ] && exit 1; \
      rm -rf /var/cache/apt/archives/partial/* && apt-get update; \
    done \
 && rm -rf /var/lib/apt/lists/*

# vcpkg-install.sh does `cd "$(dirname "$0")/.."` and expects vcpkg.json and
# vcpkg-triplets/ there, so the repository layout is kept. It clones vcpkg to
# $VCPKG_ROOT and installs FFmpeg into ./vcpkg_installed.
RUN mkdir -p /opt/ffmpeg-build /opt/vcpkg \
 && chown openhands:openhands /opt/ffmpeg-build /opt/vcpkg

# Switch to the agent's user before installing Rust, so CARGO_HOME ends up in
# /home/openhands/.cargo with correct ownership.
USER openhands
WORKDIR /opt/ffmpeg-build
ENV PATH="/home/openhands/.cargo/bin:${PATH}"

COPY --chown=openhands:openhands rust-toolchain.toml vcpkg.json ./
COPY --chown=openhands:openhands scripts/ scripts/
COPY --chown=openhands:openhands vcpkg-triplets/ vcpkg-triplets/

# Versions of the cargo tools match .github/workflows/build.yml.
RUN TOOLCHAIN="$(awk -F'"' '/^channel/ {print $2; exit}' rust-toolchain.toml)" \
 && curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain none --profile minimal \
 && rustup toolchain install "$TOOLCHAIN" --profile minimal \
      --component clippy --component rustfmt --component llvm-tools-preview \
 && rustup default "$TOOLCHAIN" \
 && rustc --version && cargo --version \
 && cargo install --locked cargo-llvm-cov --version 0.9.2 \
 && cargo install --locked cargo-deny --version 0.22.1

ENV VCPKG_ROOT=/opt/vcpkg \
    VCPKG_FORCE_SYSTEM_BINARIES=1
RUN scripts/vcpkg-install.sh

# A fixed path for the build of the detected triplet, so a fresh clone of the
# repository builds without running scripts/ffmpeg-env.sh (which keeps working:
# it respects an existing FFMPEG_DIR).
USER root
RUN ln -s "$(ls -d /opt/ffmpeg-build/vcpkg_installed/*-release | head -1)" /opt/ffmpeg
ENV FFMPEG_DIR=/opt/ffmpeg \
    LD_LIBRARY_PATH=/opt/ffmpeg/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}

USER openhands
WORKDIR /home/openhands
