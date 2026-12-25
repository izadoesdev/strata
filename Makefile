APP = target/Strata.app
export MACOSX_DEPLOYMENT_TARGET = 12.0
CLI = $(HOME)/.local/bin/strata
DEST = $(HOME)/Applications/Strata.app
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
ARCHIVE = target/Strata-$(VERSION)-arm64.tar.xz

# Homebrew's Rust can be older than the one GPUI needs, so rustup's comes first when it is here.
RUST := $(dir $(shell rustup which --toolchain stable cargo 2>/dev/null))
ifneq ($(RUST),)
export PATH := $(RUST):$(PATH)
endif

.PHONY: check test screens bundle install package

# Everything a change has to pass.
check: test
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

test:
	cargo test --locked

# Saves a picture of every page to target/screens.
screens:
	cargo test --locked every_page -- --ignored

# Cargo strips the program too, but its tool fails with some versions of Rust.
bundle:
	cargo build --locked --release
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	cp Info.plist "$(APP)/Contents/"
	plutil -replace CFBundleShortVersionString -string "$(VERSION)" "$(APP)/Contents/Info.plist"
	plutil -replace CFBundleVersion -string "$(VERSION)" "$(APP)/Contents/Info.plist"
	cp Strata.icns "$(APP)/Contents/Resources/"
	install -m 0755 target/release/strata "$(APP)/Contents/MacOS/Strata"
	/usr/bin/strip "$(APP)/Contents/MacOS/Strata"
	target/release/strata completions zsh > "$(APP)/Contents/Resources/_strata"
	target/release/strata completions bash > "$(APP)/Contents/Resources/strata.bash"
	target/release/strata completions fish > "$(APP)/Contents/Resources/strata.fish"
	$(NOTICES)
	codesign --force --sign - "$(APP)"
	codesign --verify --strict --deep "$(APP)"

# A copy over a downloaded one would keep its mark, and then macOS doesn't open it. Only Strata is
# ever replaced.
install: bundle
	@if [ -e "$(DEST)" ]; then test -x "$(DEST)/Contents/MacOS/Strata" && rm -r "$(DEST)"; fi
	ditto --hfsCompression "$(APP)" "$(DEST)"
	codesign --verify --strict --deep "$(DEST)"
	mkdir -p "$$(dirname "$(CLI)")"
	@if [ "$$(readlink "$(CLI)")" != "$(DEST)/Contents/MacOS/Strata" ]; then \
		ln -s "$(DEST)/Contents/MacOS/Strata" "$(CLI)"; \
	fi

# The archive for a release. It needs cargo-about (brew install cargo-about), and must not name
# the Mac it was made on.
package: NOTICES = cargo about generate --locked --target aarch64-apple-darwin about.hbs -o "$(APP)/Contents/Resources/ThirdPartyNotices.txt"
package: export RUSTFLAGS += --remap-path-prefix=$(HOME)=~
package: bundle
	test "$$("$(APP)/Contents/MacOS/Strata" --version)" = "strata $(VERSION)"
	! grep -rq "$(HOME)" "$(APP)"
	COPYFILE_DISABLE=1 /usr/bin/tar -cJf "$(ARCHIVE)" --uid 0 --gid 0 -C target Strata.app
	shasum -a 256 "$(ARCHIVE)"
