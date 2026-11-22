.PHONY: build ui test check install

build: ui  ## web UI, then the release binary with the UI embedded
	cargo build --release

ui:
	cd frontend && npm ci && npm run build

test:
	cargo test
	cd frontend && npm test

check:  ## format, lints, tests, frontend checks
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test
	cd frontend && npm run check && npm test

install: build  ## restart the user service with the new binary
	systemctl --user restart openebus-daemon
