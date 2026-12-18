.PHONY: all
all: format clippy test

.PHONY: check-format
check-format:
	make -C control check-format
	make -C dsp check-format
	make -C firmware check-format

.PHONY: format
format:
	make -C control format
	make -C dsp format
	make -C firmware format

.PHONY: clippy
clippy:
	make -C control clippy
	make -C dsp clippy
	make -C firmware clippy

.PHONY: test
test:
	make -C control test
	make -C dsp test

.PHONY: update
update:
	make -C control update
	make -C dsp update
	make -C firmware update

.PHONY: clean
clean:
	make -C control clean
	make -C dsp clean
	make -C firmware clean

.PHONY: bloat
bloat:
	make -C firmware bloat

.PHONY: flash
flash:
	make -C firmware flash

.PHONY: flash-dfu
flash-dfu:
	make -C firmware flash-dfu

.PHONY: diagnostics
diagnostics:
	make -C firmware diagnostics

.PHONY: manual/user
manual/user:
	make -C manual/user

.PHONY: manual/build
manual/build:
	make -C manual/build

.PHONY: test-groovebox
test-groovebox:
	make -C control test-groovebox

.PHONY: build-firmware
build-firmware:
	make -C firmware build

.PHONY: check-groovebox-size
check-groovebox-size:
	make -C firmware check-groovebox-size

.PHONY: check-groovebox-stack
check-groovebox-stack:
	make -C firmware check-groovebox-stack

# Groovebox firmware (Kotekan). Plain flash/flash-dfu above write the
# LEGACY arplus firmware; these write the groovebox firmware.
.PHONY: build-groovebox
build-groovebox:
	make -C firmware build-groovebox

.PHONY: flash-groovebox
flash-groovebox:
	make -C firmware flash-groovebox

.PHONY: flash-dfu-groovebox
flash-dfu-groovebox:
	make -C firmware flash-dfu-groovebox

.PHONY: bloat-groovebox
bloat-groovebox:
	make -C firmware bloat-groovebox
