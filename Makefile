APP = target/Strata.app
DEST = $(HOME)/Applications/Strata.app

.PHONY: bundle install test
bundle:
	cargo build --locked --release
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	cp Info.plist "$(APP)/Contents/"
	cp Strata.icns "$(APP)/Contents/Resources/"
	install -m 0755 target/release/strata "$(APP)/Contents/MacOS/Strata"
	codesign --force --sign - "$(APP)"
	codesign --verify --strict --deep "$(APP)"

test:
	cargo test --locked --release

install: bundle
	ditto --hfsCompression "$(APP)" "$(DEST)"
	codesign --verify --strict --deep "$(DEST)"
