CARGO = cargo +1.86.0

.PHONY: all
all: format clippy test

.PHONY: check-format
check-format:
	$(CARGO) fmt --all -- --check

.PHONY: format
format:
	$(CARGO) fmt --all

.PHONY: clippy
clippy:
	$(CARGO) clippy --all -- -D warnings

.PHONY: test
test:
	$(CARGO) test

.PHONY: update
update:
	$(CARGO) update

.PHONY: clean
clean:
	$(CARGO) clean

.PHONY: test-groovebox
test-groovebox:
	$(CARGO) test --features groovebox
