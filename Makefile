APP = target/Strata.app
export MACOSX_DEPLOYMENT_TARGET = 12.0
CLI = $(HOME)/.local/bin/strata
DEST = $(HOME)/Applications/Strata.app
VERSION := $(shell plutil -extract CFBundleShortVersionString raw -o - Info.plist)
ARCHIVE = target/Strata-$(VERSION)-$(shell lipo -archs "$(APP)/Contents/MacOS/Strata").tar.xz

.PHONY: bundle install test package
bundle:
	cargo build --locked --release
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	cp Info.plist "$(APP)/Contents/"
	cp Strata.icns "$(APP)/Contents/Resources/"
	install -m 0755 target/release/strata "$(APP)/Contents/MacOS/Strata"
	$(NOTICES)
	codesign --force --sign - "$(APP)"
	codesign --verify --strict --deep "$(APP)"

test:
	cargo test --locked --release

install: bundle
	ditto --hfsCompression "$(APP)" "$(DEST)"
	codesign --verify --strict --deep "$(DEST)"
	mkdir -p "$$(dirname "$(CLI)")"
	@if [ "$$(readlink "$(CLI)")" != "$(DEST)/Contents/MacOS/Strata" ]; then \
		ln -s "$(DEST)/Contents/MacOS/Strata" "$(CLI)"; \
	fi

# Release packaging also needs cargo-about (brew install cargo-about).
package: NOTICES = cargo about generate --locked --target aarch64-apple-darwin about.hbs -o "$(APP)/Contents/Resources/ThirdPartyNotices.txt"
package: export RUSTFLAGS += --remap-path-prefix=$(HOME)=~
package: bundle
	test "$$("$(APP)/Contents/MacOS/Strata" --version)" = "strata $(VERSION)"
	COPYFILE_DISABLE=1 /usr/bin/tar -cJf "$(ARCHIVE)" --uid 0 --gid 0 -C target Strata.app
	shasum -a 256 "$(ARCHIVE)"
