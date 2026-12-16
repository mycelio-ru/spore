BIN       := spore
DIST      := dist
FEATURES  ?=

.PHONY: clean build

clean:
	cargo clean
	rm -rf $(DIST)

build:
	cargo build --release -p $(BIN) $(if $(FEATURES),--features "$(FEATURES)")
