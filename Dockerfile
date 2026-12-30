# The image of the GitHub Action in action/: wkhtmltopdf and wkhtmltoimage with
# Qt WebEngine, and the fonts they need.
#
# This file is not in action/ because GitHub builds an action's image from the
# directory that holds its Dockerfile, and the build needs the whole repository.
#
# Both stages use the release of Ubuntu that CI tests the Qt backend on.

FROM ubuntu:24.04 AS builder

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        libgl-dev \
        libssl-dev \
        pkg-config \
        qt6-base-dev \
        qt6-webengine-dev \
    && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain stable
ENV PATH="/root/.cargo/bin:${PATH}"

WORKDIR /src
COPY . .
RUN cargo build --locked --release -p wkhtmltopdf-cli --features qt-webkit


FROM ubuntu:24.04 AS runtime

ENV DEBIAN_FRONTEND=noninteractive

# libqt6webenginewidgets6 depends on all the engine needs: the other Qt
# libraries with the "offscreen" platform plugin, Chromium's helper process,
# and its data files.
#
# A workflow cannot add fonts to this image, and text without a font prints as
# boxes.  Liberation stands in for Arial, Times New Roman and Courier New.
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        fonts-dejavu-core \
        fonts-liberation \
        fonts-noto-cjk \
        fonts-noto-color-emoji \
        fonts-noto-core \
        libqt6webenginewidgets6 \
    && rm -rf /var/lib/apt/lists/*

# Chromium has no sandbox as root, which is how GitHub runs actions.  The
# container, made for one conversion, is what isolates the page.
ENV QTWEBENGINE_DISABLE_SANDBOX=1

COPY --from=builder /src/target/release/wkhtmltopdf   /usr/local/bin/
COPY --from=builder /src/target/release/wkhtmltoimage /usr/local/bin/
COPY --chmod=755 action/entrypoint.sh /entrypoint.sh

ENTRYPOINT ["/entrypoint.sh"]
