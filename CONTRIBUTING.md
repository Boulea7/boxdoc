# Contributing to boxdoc

Thanks for helping! boxdoc is in early development; the full guide grows with the project.

## Setup

You need Rust 1.89 or newer ([rustup](https://rustup.rs)).

```sh
git clone https://github.com/Jesse-11/boxdoc && cd boxdoc
cargo test --workspace
```

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org) (`feat:`, `fix:`, `docs:`, `test:`, `ci:`, `chore:`). 
Pull requests are squash-merged, so the PR title becomes the commit message.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). Be kind.
