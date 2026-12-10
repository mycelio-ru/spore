BIN       := spore
DIST      := dist

.PHONY: clean build

clean:
	cargo clean
	rm -rf $(DIST)

build:
	cargo build --release -p $(BIN)
