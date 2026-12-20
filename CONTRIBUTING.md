# Contributing

Contributions are welcome: code, device definitions, documentation, test
reports from real installations.

## Licence and sign-off

openebus is licensed under the GNU General Public License version 3
(GPL-3.0-only, see `LICENSE`), and every contribution is accepted under the
same licence. Contributors keep the copyright of their work.

Each commit must carry a `Signed-off-by` line with your name and email
(`git commit -s`). With it you certify the
[Developer Certificate of Origin 1.1](https://developercertificate.org/):
that you wrote the change or have the right to submit it under the
project's licence. Do not submit code or data copied from sources whose
licence does not allow it (for example manufacturer software or
documentation under restrictive terms).

## Before you send a change

- `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (what CI runs)
- firmware: `cd firmware && cargo clippy --release -- -D warnings && cargo build --release`
- web interface: `cd firmware-ui && npm run format && npm run check && npm test`; with `npm run build` and
  `cargo build -p openebus-sim -p openebus-cli` done, also `npm run e2e` (browser
  tests against the simulator, see [docs/development.md](docs/development.md#browser-tests))
- Firmware changes that touch the bus need a test on real hardware, or a
  clear note that they are untested.

See [docs/development.md](docs/development.md) for the layout and the tools.
