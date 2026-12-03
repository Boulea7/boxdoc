# Contributing to boxdoc

+Thanks for helping! This guide covers everything from setup to a merged pull request.

## Setup

+You need Rust 1.89 or newer ([rustup](https://rustup.rs)). For the end-to-end tests you also need Docker.

```sh
git clone https://github.com/Jesse-11/boxdoc && cd boxdoc
+cargo test --workspace        # unit + snapshot tests, no Docker needed
+cargo run                     # open the TUI against your local engine
```

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you changed anything that talks to Docker, also run the end-to-end tests:

```sh
scripts/build-test-image.sh   # builds a one-file test image, no registry needed
cargo test -p boxdoc --test docker -- --ignored --test-threads=1
```

CI runs all of the above, plus a check on the minimum supported Rust version and `cargo deny` (licences and security advisories).

## Snapshot tests

Every screen is tested with [insta](https://insta.rs). If you change the UI on purpose, the tests fail and show a diff. Review the change, then accept it:

```sh
cargo install cargo-insta
cargo insta review
```

Commit the updated `.snap` files with your change.

## Updating the check JSON schema

If you change the `boxdoc check --json` output, review whether `SCHEMA_VERSION` needs a bump. Regenerate `schema/check.schema.json` and commit it with the change.

```sh
UPDATE_CHECK_SCHEMA=1 cargo test -p boxdoc check_schema_matches_file
```

## Updating the demo GIF

The GIF at the top of the README is generated from `docs/demo.tape` with [vhs](https://github.com/charmbracelet/vhs), so it can be re-recorded after UI changes instead of captured by hand.

```sh
sudo apt install vhs ttyd ffmpeg   # see the vhs README for other platforms
cargo build --release
scripts/build-test-image.sh
vhs docs/demo.tape                 # writes docs/demo.gif
```

The tape starts its own demo containers and a recorder (with crash data in `/tmp/boxdoc-demo`) and removes them at the end. Keep the GIF under ~5 MB, and commit the `.tape` and `.gif` together.

## Making a demo container misbehave

```sh
docker run -d --name hog  --cpus 0.2  boxdoc-stress:test cpu 2        # throttled
docker run -d --name leak --memory 64m boxdoc-stress:test mem 60 50   # near its limit
docker run -d --name oom  --memory 32m boxdoc-stress:test mem 100 30  # OOM-killed
docker run -d --name fail             boxdoc-stress:test exit 3 2000  # app error
```

## Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org), because release-plz builds the changelog and picks the next version from them:

- `feat: detect PID limit exhaustion`: a new feature (minor version)
- `fix: handle missing memory.events`: a bug fix (patch version)
- `docs:`, `test:`, `refactor:`, `ci:`, `chore:`: no release on their own
- `feat!:` or a `BREAKING CHANGE:` footer: a breaking change to the CLI, the JSON output or the database

## Where to start

- Issues labelled `good first issue` are scoped to easy contributions.
- New diagnosis rules are a great first contribution; see "Adding a diagnosis rule" in [ARCHITECTURE.md](ARCHITECTURE.md).

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). Be kind.
