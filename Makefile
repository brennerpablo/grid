.PHONY: build test app install dmg run clean icon samples

export PATH := $(HOME)/.cargo/bin:$(PATH)

build:
	cargo build --release

test:
	cargo test --release

app:
	scripts/build-app.sh

install:
	scripts/build-app.sh --install

# The app in a .dmg to download (GitHub Releases): Apple silicon, not notarized.
dmg:
	scripts/build-dmg.sh

run: app
	open build/grid.app

clean:
	rm -rf build target

# The app icon, drawn by scripts/app-icon.swift. The .icns is kept in assets/, so a build doesn't redraw it.
icon:
	swift scripts/app-icon.swift assets/grid.icns

# The messy example files of samples/insights/.
samples:
	python3 scripts/make_insight_samples.py
