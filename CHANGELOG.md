# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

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
