# Sandbox image for C and C++ repositories: GCC with CMake, Ninja and GoogleTest.
FROM gcc:14
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake ninja-build libgtest-dev pkg-config \
 && rm -rf /var/lib/apt/lists/*
RUN useradd --create-home --uid 1000 builder
USER builder
