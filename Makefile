TARGET ?= $(shell rustc --print host-tuple)
GLIBC ?= 2.39
ZIG_TARGET := $(TARGET)$(if $(filter %-unknown-linux-gnu,$(TARGET)),.$(GLIBC))

.PHONY: build debug test clean

build: FLAGS := --release
debug: export CARGO_PROFILE_DEV_DEBUG := 2
# Skip cargo-zigbuild's package probe and use Zig from PATH.
build debug: export CARGO_ZIGBUILD_ZIG_COMMAND = $(shell command -v zig)
build debug:
	cargo zigbuild --locked -p spore --target $(ZIG_TARGET) $(FLAGS)

test:
	cargo test --locked --workspace

clean:
	cargo clean
