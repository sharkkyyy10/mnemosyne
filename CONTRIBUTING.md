# Contributing

1. Install Node 22 or newer, Rust stable (via rustup), git, curl and bash.
2. Run `bash scripts/setup.sh` once. It installs the Rust components, the `wasm32-unknown-unknown` target, the site dependencies and the Playwright browser.
3. Run `git config core.hooksPath scripts/hooks` to enable the commit hooks.
4. Make your change, then run `bash scripts/check.sh`. It is the single quality gate: formatting, clippy with warnings as errors, every Rust test, the WebAssembly build, the site lint, type check, unit tests, build and browser tests, and a deploy dry run.
5. Use Conventional Commits (`feat:`, `fix:`, `docs:`...) in the imperative mood, with a subject of at most 72 characters.

Never weaken or skip a test to make it pass. Fix the code instead.
