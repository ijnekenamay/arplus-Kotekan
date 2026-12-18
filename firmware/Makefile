CARGO = cargo +1.86.0

.PHONY: all
all: format clippy

.PHONY: check-format
check-format:
	$(CARGO) fmt --all -- --check

.PHONY: format
format:
	$(CARGO) fmt --all

.PHONY: clippy
clippy:
	# Not --all --tests: the kit-profiler bin has no test harness on thumb.
	$(CARGO) clippy -p arplus-firmware --tests -- -D warnings
	$(CARGO) clippy -p arplus-kit-profiler -- -D warnings

.PHONY: update
update:
	$(CARGO) update

.PHONY: clean
clean:
	$(CARGO) clean

.PHONY: bloat
bloat:
	$(CARGO) size --bin main --release -- -m
	$(CARGO) bloat --release

.PHONY: flash
flash:
	$(CARGO) run --release --features idle-measuring

.PHONY: flash-dfu
flash-dfu:
	$(CARGO) objcopy --release -- -O binary target/arplus.bin
	dfu-util -a 0 -s 0x08000000:leave -D target/arplus.bin -d ,0483:df11

.PHONY: diagnostics
diagnostics:
	$(CARGO) test --release --test diagnostics

.PHONY: build
build:
	$(CARGO) build --release

.PHONY: build-groovebox
build-groovebox:
	$(CARGO) build --release --features groovebox

# Flash load size gate for the groovebox image: .vector_table + .text +
# .rodata + .data must stay within 120 KiB (see docs/review-2026-12-18.md).
GROOVEBOX_SIZE_LIMIT = 122880
GROOVEBOX_ELF = target/thumbv7em-none-eabihf/release/main

.PHONY: check-groovebox-size
check-groovebox-size: build-groovebox
	@size -A $(GROOVEBOX_ELF) | awk -v limit=$(GROOVEBOX_SIZE_LIMIT) ' \
		$$1 == ".vector_table" || $$1 == ".text" || $$1 == ".rodata" || $$1 == ".data" { total += $$2; printf "%s %d\n", $$1, $$2 } \
		END { printf "groovebox load size: %d bytes (limit %d, headroom %d)\n", total, limit, limit - total; if (total > limit) exit 1 }'

# Groovebox firmware (Kotekan). The plain flash/flash-dfu/bloat targets
# above build the LEGACY arplus firmware; use these for the groovebox.
# Same commands as the legacy ones plus the groovebox feature.
# NOTE: not yet verified on hardware (no board was flashed while adding
# these); they are correct by construction from the legacy targets.

.PHONY: flash-groovebox
flash-groovebox:
	$(CARGO) run --release --features idle-measuring,groovebox

.PHONY: flash-dfu-groovebox
flash-dfu-groovebox:
	$(CARGO) objcopy --release --features groovebox -- -O binary target/arplus-groovebox.bin
	dfu-util -a 0 -s 0x08000000:leave -D target/arplus-groovebox.bin -d ,0483:df11

.PHONY: bloat-groovebox
bloat-groovebox:
	$(CARGO) size --bin main --release --features groovebox -- -m
	$(CARGO) bloat --release --features groovebox
