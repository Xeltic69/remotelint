# Contributing

Thanks for helping. Issues with a minimal Luau snippet (false positive or
missed exploit) are the most useful contribution.

1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and
   `cargo test` must pass. For the desktop app (`gui/`, a workspace member
   with its own dependencies) also `cargo fmt --all --check`,
   `cargo clippy -p remotelint-gui --all-targets -- -D warnings` and
   `cargo test -p remotelint-gui`. Keep UI-independent logic in
   `gui/src/state.rs` so that it can be unit-tested.
2. Behaviour changes need a golden vector in `tests/vectors/` (see its README).
   Regenerate with `REMOTELINT_BLESS=1 cargo test --test golden` and review the diff.
   Detection changes also run the synthetic mutation benchmark
   (`tests/synth/README.md`); a new failure there fails the build, and an
   improvement is recorded with `SYNTH_UPDATE=1 cargo test --test synth`.
3. New rules get the next free `RLxxx` ID (IDs are never reused), an entry in
   `src/rules.rs`, a page in `docs/rules/` and a changelog line.
4. Keep heuristics conservative: a missed issue is better than noise that
   teaches people to ignore the tool. Back claims about Roblox behaviour with a
   link to the official documentation.

Commits: small and logical. By contributing you agree your work is released
under the MIT licence.
