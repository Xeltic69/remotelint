# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.2.1] - 2026-12-10

### Fixed
- A wrapper argument that is a plain name or member access (`guard(onBuy, cooldown)`,
  `guard(onBuy, config.cooldown)`, `RateLimit.wrap(function ... end, cooldown)`) was
  treated as a schema and silenced all findings for the handler. Only table
  constructors, calls and names containing `schema`/`validat` count now.
- `function(...)` handlers: the first vararg (`local player, x = ...`) is the
  sender and is no longer reported as a client argument.
- `...` of a closure nested in a handler is no longer attributed to the handler.
- `local a, b = ..., 5` and `local five, c = 5, ...` bind varargs by position
  instead of marking every name as a client argument.

### Added
- Regression vectors in `handlers_wrapped` and `handlers_varargs` and asserting
  tests in `tests/robust.rs`.

## [0.2.0] - 2026-12-10

### Added
- Handlers passed through a wrapper call (`:Connect(RateLimit.wrap(function ... end))`,
  `guard(onBuy, 1)`, nested wrappers) are now analysed instead of counted as
  unresolved. RL005 is not reported for wrapped handlers (the wrapper may
  rate-limit); a schema-like extra argument to the wrapper marks the arguments
  as validated.
- Arguments named from varargs (`function(player, ...) local a, b = ... end`)
  are analysed as client arguments.
- Golden vectors `handlers_wrapped` and `handlers_varargs`.

### Changed
- `tests/vectors/handlers_forms`: the wrapped handler is now analysed (one new RL001).

## [0.1.1] - 2026-12-10

### Fixed
- Text summary now reports the number of files with findings and, separately,
  the number of scanned files (`N finding(s) in K file(s) (M scanned)`);
  it previously printed the scanned-file count as if it were files with findings.

## [0.1.0] - 2026-12-10

### Added
- Luau parsing with `full_moon` (Luau syntax), recursive scan of `.lua`/`.luau`
  files, client-folder and vendor-folder skipping, `remotelint.toml` config.
- Handler discovery: `OnServerEvent:Connect/connect/Once/ConnectParallel`,
  `OnServerInvoke = function`, handlers passed by local or module function name.
- Rules RL001-RL006 with documentation in `docs/rules/`.
- Inline suppression (`-- remotelint-ignore: RULE`, `-- remotelint-ignore-file: RULE`).
- Text, JSON and SARIF 2.1.0 output; exit codes 0/1/2; `--fail-on`.
- Golden test vectors, SARIF schema validation test, CLI tests.
- Real-world check on 11 public Roblox game repositories (`docs/real-world-check.md`).
