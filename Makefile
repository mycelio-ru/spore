TARGET ?= $(shell rustc --print host-tuple)
GLIBC ?= 2.39
ZIG_TARGET := $(TARGET)$(if $(filter %-unknown-linux-gnu,$(TARGET)),.$(GLIBC))

.PHONY: build debug test clean docs

build: FLAGS := --release
debug: export CARGO_PROFILE_DEV_DEBUG := 2
# Skip cargo-zigbuild's package probe and use Zig from PATH.
build debug: export CARGO_ZIGBUILD_ZIG_COMMAND = $(shell command -v zig)
build debug:
	cargo zigbuild --locked -p spore --target $(ZIG_TARGET) $(FLAGS)

test:
	cargo test --locked --workspace

BRAND := docs/ai/logo/Mycelio-68
NUNITO := $(BRAND)/fonts/Nunito

docs: docs/asset/mycelio-light.svg docs/asset/mycelio-dark.svg \
      $(patsubst docs/d2/%.d2,docs/asset/%.svg,$(wildcard docs/d2/*.d2))

docs/asset/mycelio-%.svg: $(BRAND)/logos/%/terra/mycelio-68-right.svg Makefile
	mkdir -p $(@D)
	cp $< $@

docs/asset/%.svg: docs/d2/%.d2 docs/d2/styles/mycelio.d2 $(wildcard $(NUNITO)-*.ttf)
	mkdir -p $(@D)
	d2 --pad 24 --font-regular $(NUNITO)-400.ttf --font-italic $(NUNITO)-400-italic.ttf \
		--font-semibold $(NUNITO)-600.ttf --font-bold $(NUNITO)-700.ttf $< $@

clean:
	cargo clean
