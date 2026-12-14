# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.8.0] - 2026-12-14

Detection precision release. This entry is self-contained: it lists every
change since 0.7.0. The command line, the config file and the output formats
stay compatible (new fields only: `confidence` in JSON and SARIF,
`min_confidence`, `sinks`, `listeners`, `decoders`).

Install: `cargo install --git https://github.com/Xeltic69/remotelint --tag v0.8.0 --locked remotelint`,
the release zips, or `uses: Xeltic69/remotelint@v0.8.0` in GitHub Actions.

Measured accuracy (a second independent test on 28 never-seen repositories,
every finding labelled from the source; this is the build before the fixes
listed below): 97 findings, 8 abusable (8%), 61 low impact, 27 wrong, 1
unclear (71% factually correct). The released 0.7.0 on the same repositories:
66 findings, 6 abusable (9%), 44 low impact, 16 wrong (76% correct). So
**0.8.0 is not better than 0.7.0 on unseen games**: +2 abusable, +17 low
impact, +11 false positives. "High" confidence was 21% abusable (3 of 14),
not the 80% the calibration showed on the findings it was written from.
RL002 was the weakest rule (14 of 16 wrong, 12 from one unrecognised integer
idiom). Real bugs in unflagged handlers are still missed (NaN through
`math.floor(tonumber(x) or 0)`, a task completed with any id, a teleport to
any hide spot, a mining remote with no cooldown, a free client-chosen tier,
mounting any horse, reading any save), and 56 handlers behind
`Net.onServerInvoke("Name", fn)` went unanalysed without a hint. Details,
method and caveats: README and `docs/real-world-check.md`. The first test (26
repositories: 59 findings, 7 abusable, 50 low impact, 2 wrong) gave the same
picture and its repositories were then used for tuning.

Fixed after the second test (general patterns, own reproductions in
`tests/bench/second_test_generalisation.luau`; not re-measured on unseen
code):

- RL002: `x ~= math.floor(x)`, `x == math.floor(x)` and `x % k ~= 0` for any
  literal `k` count as NaN checks (before only `x % 1`); a range that has to
  hold for the branch to run (`if x >= 1 and x <= 10 then`) accepts no NaN; a
  NaN check later in the same condition covers the uses earlier in it.
- `table.find(serverList, x)` is a membership check; a guard that returns
  inside a loop over a literal list of arguments checks all of them.
- Handlers registered by `onServerInvoke("Name", fn)` / `onServerEvent("Name",
  fn)` wrappers are found without configuration, and such files count for the
  "mention remotes but few handlers" hint.
- Confidence: RL001 about arithmetic or a comparison is at most medium unless
  the value is also kept.
- README: "Latest release" says v0.7.0 until 0.8.0 is released; the accuracy
  section holds the numbers above.

Fixed after the first test (the 26 repositories are now tuning data):

- **Confidence is calibrated against all labelled findings** (188: the 129
  sampled tuning findings and the 59 of the independent test). The high
  group went from 43 findings with 21 abusable (49%) to 25 with 20
  abusable (80%); medium kept its 20 abusable findings, one abusable RL006
  (a library method that loops `InvokeClient` and is never called in the
  scanned code) moved from high to low. The rules were written while reading
  these findings, so 80% is in-sample; on the 28 unseen repositories of the
  second test the high group was 21% abusable.
  What changed: a finding in code only owners, admins or listed users reach
  (`if isOwner(plr) then`, an owner or allow list searched with
  `table.find`, a same-file helper that does that) is low; RL006 in a loop
  of a function nothing calls is low; RL001 on a value that is only indexed,
  iterated or computed with and never stored or used by a sink is medium
  (a stored raw value, a table key, a loop bound or a broken guard stays
  high); folders named `reference`, `vendor`, `sample`, `fixture`, `mock`,
  `example*` and similar join the benchmark/test/example cap.
- The benchmark/test/example/vendored cap reads the path relative to the
  project root (the nearest folder with a `.git`), so the same repository is
  graded the same from the repository or from a folder above it, and folders
  above the project never count. A folder scanned on its own is treated as
  the game (see `docs/confidence.md`).
- Handlers registered by a string are found without configuration:
  `network:create(name, "RemoteFunction", "OnServerInvoke", fn)` or any call
  with an `"OnServerEvent"`/`"OnServerInvoke"` string and a function (a
  `Bindable*` class string excludes it). One scanned game went from 15 to 125
  analysed handlers. A scan with many scripts that mention remotes but few
  recognised handlers says so and points to `listeners`.
- A value that passes through a decoder (`msgpack.decode`, `JSONDecode`,
  `deserialize*`, `unpack*`, `buffer.read*`) stays client-controlled; own
  decoders go under the new `decoders` setting.
- RL003 (note, medium): `player:Kick()` without `return` followed by a write
  of the rejected value.
- RL004 (medium, or low for a table of handlers): a call to a member the
  client picks by name, `Service[name](Service, ...)` or through a local; a
  membership check of the name silences it, and the lookup that picks the
  member is no membership check.
- RL003 (note, low): a client item name looked up only in a global table by
  an equip remote, with no ownership word anywhere in the handler.
- False positives: a checker object built by a type library
  (`local C = gt.build(spec)`, `C:assert(x)`, `:Check`, `:Validate`) validates
  its argument; a loop over a server list that must match the client value
  before the code goes on (`found = true` ... `if not found then return end`)
  validates it.
- Docs: README held-out row (the 41 findings are the pre-release build, the
  released 0.7.0 gives 36), the cap no longer depends on the scan root.

- RL004/RL005: a leaderstats value object kept in a local
  (`local s = player.leaderstats.Coins; s.Value = s.Value + n`) is a
  currency write like the full path and like `s.Value += n`; before, the
  plain assignment produced neither RL004 nor RL005.

Detection engine:

- **Checks must dominate the use they protect.** A type, range, NaN,
  ownership, distance or admin check now counts only where it holds: before
  the use, in a block that still applies there, and in the right direction
  (`if typeof(x) == "number" then return end` no longer counts as a type
  check; a check in a sibling branch or after the use does not cover it).
  Same-file helper functions are judged by what their body checks, not by
  their name; `assert(...)`, `else` exits, local copies, `rawget` and
  distances kept in locals are understood.
- **Client values are followed across functions and modules.** A value
  that reaches a helper is tracked into it (sinks, changes of client
  Instances, damage, actions on a client Player, raw table keys and loop
  bounds), up to 4 levels deep and cycle-safe, through return values
  (`local total = priceOf(item, qty)`), into methods of objects a lookup
  returned (`Rounds[id]:Play(move)`) and into functions of `require`d
  modules inside the scanned tree (relative, service and string paths;
  ambiguous names are not followed; modules are parsed lazily and once).
  A handler whose body is in another module is analysed and reported at its
  registration. Works for Rojo trees and place files. See `docs/following.md`.
- **`sinks` and `listeners` in `remotelint.toml`.** `sinks = ["removeMoney=decrease",
  "*.damage=always"]` makes your own money/damage helpers RL004 sinks (kinds
  `bounded`, `decrease`, `always`); `listeners = ["NetworkGuard.Listen"]`
  registers your own handler wrappers. A scan that finds remotes but 0
  handlers now says how to register a wrapper (`stats.files_mentioning_remotes`
  in JSON).
- RL003: a client id that picks an object out of a server table and then
  changes it with client data, with no ownership or turn condition, and a
  client name stored as the sender's equipped item without an ownership
  condition (note). Conservative: sender-keyed tables, sender-aware calls
  and ownership words suppress it.
- **Confidence levels** (`high`, `medium`, `low`) on every finding, shown in
  text, JSON (`confidence`), SARIF (`properties.confidence`, `rank`) and the
  desktop app (column and filter). Only high-confidence definite shapes stay
  errors; uncertain shapes are capped at warning or note. New
  `min_confidence` setting and `--min-confidence` option. See
  `docs/confidence.md`.
- RL005: a limiter must come before the costly work and hold there; names
  such as `cooldown` count only when called or written; limiter helpers with
  any name are recognised by their body (clock plus stored timestamp);
  costly work in same-file helpers is reported at the call; remotes
  registered by a same-file wrapper (`listen(remote, fn)`) are found.
- New findings: a raw client value stored into a table slot (RL001), a
  client string as `Instance.new` class name (RL004), a client value relayed
  with `FireAllClients` and no limiter (RL005), `for ... in data or {}`
  (RL001), damage or actions through a member found on a client-chosen
  Instance (`target:FindFirstChildOfClass("Humanoid")`, RL003), and the
  credit side of a transfer needs both bounds (RL004).
- Fewer false findings: remotes registered only under
  `if RunService:IsStudio()`, ownership checked against `workspace`/`game`,
  and distance measured from a fixed world point are no longer counted as
  protection or as exploits where they are not.

- Precision pass from independent labels (129 findings and 40 unflagged
  handlers of the tuning corpus, see `docs/real-world-check.md`):
  - RL006 is graded by what a silent client stalls: inside a loop `high`, a
    plain call `medium`, a spawned thread, Promise, event callback, `pcall`,
    returned wrapper or a spec file `low`. On the tuning corpus 826 high
    findings became 11 high, 51 medium and 764 low.
  - RL003: a handler argument overwritten by a server value
    (`local car = workspace:FindFirstChild(player.Name .. "Car")`) is no
    longer the client's value; an `if` that returns and whose condition only
    establishes a check when true (`if v:IsDescendantOf(plot) then ... return
    true end`) guards its own block instead of being read as a reject guard;
    a distance kept in a local of a local reaches helpers; `part.Parent ==
    script.Parent` lowers a modification to medium.
  - RL003 (note): a handler without a player argument that changes shared
    state (`workspace.Gate.Open.Value = true`), found in a train kit where
    any player could drive the train.
  - RL001: `#x` of an unchecked argument and handlers that let only one fixed
    player through (`if player ~= Owner then return end`) are low; RL002 is
    never above medium; a handler that is one `IsStudio()` branch is skipped.
  - Findings in benchmark, test, spec and example folders are capped at low.
  - On 129 labelled findings: all 36 TP still reported, 0 new reports on the
    34 unflagged handlers labelled OK; high-confidence findings on the tuning
    corpus 1099 -> 197 (in-sample, tuning data).
- Test tooling: a synthetic mutation benchmark (`tests/synth.rs`, 82 handler
  templates, about 3500 generated files with known truth). It removes,
  displaces, branches or breaks one guard at a time and swaps guards for
  equivalent shapes, then reports recall and false positives per rule; a
  checked-in baseline makes the test fail when accuracy gets worse.

## [0.7.0] - 2026-12-11

First release since 0.4.1 (0.5.0 to 0.6.2 were never tagged). This entry
is self-contained; the sections of the untagged versions below have the
details of everything except detection.

New since 0.4.1, in short:

- **Place and model files:** `remotelint MyGame.rbxl` scans `.rbxl`,
  `.rbxlx`, `.rbxm` and `.rbxmx` saved from Studio, no Rojo needed;
  findings name the instance path (`ServerScriptService.Shop.Handler`).
- **Desktop app `remotelint-gui`** for Windows, macOS and Linux
  (`remotelint-gui-<version>-<platform>.zip`): open or drop a place file,
  script or project folder, filter the findings, read the code and the fix,
  export JSON or SARIF.
- **`--explain <RULE>`** prints what a rule means and how to fix it, with
  Luau code and further reading.
- **Networking libraries:** server listeners of ByteNet, Blink, Zap,
  Packet, Red, BridgeNet2, Warp, Comm and Net are analysed as handlers.
- **More accurate detection** (below): on the 41 public game repositories
  used for tuning, the findings labelled false positive by hand went from 9
  to 0. On 11 held-out repositories 0.7.0 as first measured was about as
  precise as 0.6.2 (41 findings, 5 FP, 88% factually correct vs 86%); the
  fixes listed under "Fixes from the held-out check" remove those 5 FPs.

### Fixes from the held-out check

Each fix generalises a pattern found on the held-out repositories and has a
self-written reproduction in `tests/bench/rl_generalization.luau`.

- **RL001 scope:** a vararg argument (`local key = ...`) is only tracked
  from its declaration to the end of its block. A server-made `local key =
  HttpService:GenerateGUID()` in a sibling branch is another variable and
  is no longer reported.
- **RL002:** the integer check `x % 1 ~= 0` (or `== 0`) counts as a
  NaN/infinity check (NaN % 1 and inf % 1 are NaN).
- **RL005, fake limits:** a time call (`os.clock()`, `tick()`) only counts
  as a rate limit when a timestamp is written somewhere in the file to a
  name the handler reads; a timestamp table that is compared but never
  written is reported. Rate-limit evidence in one branch of an `if` no
  longer covers work in a sibling branch.
- **RL005, work bounded by state:** a loop that destroys or re-parents the
  items it iterates, `LoadCharacter` behind `if not player.Character`, and
  work behind a stock check that the handler spends (`if item.Ammo < n then
  return end` ... `item.Ammo = 0`, `money.Value -= price`) are no longer
  reported.
- **RL004:** a client number used as a numeric `for` bound (`for q =
  -radius, radius do`, also in a same-file helper) needs an upper bound (a
  huge value hangs the server). `math.min`/`math.max` only bound a value
  when one argument is free of client values.

### Usability changes in 0.7.0

- **Suppression typos are reported:** `-- remotelint-ignore: RL05` (unknown
  rule) used to hide every rule on the line; it now suppresses nothing and
  prints `warning: <file>:<line>: suppression comment: unknown rule ...`.
  A missing colon (`-- remotelint-ignore RL005`) is read as the rule list
  and warned about. Text after the list (`-- reason`) is a free-form reason.
  The warnings also appear in the JSON `warnings` array and in the desktop
  app's *Warnings* tab.
- **`remotelint --init`** writes a commented `remotelint.toml` with every
  option (never overwrites).
- **Double-clicked `remotelint.exe`** (Windows) prints how to use it and
  waits for Enter instead of closing at once; a place file dropped onto the
  exe is scanned and the window stays open.
- **Text report:** the *How to fix* block also says how to suppress a wrong
  finding and, for RL001-RL003 and RL005, where to list your own validator
  or rate limiter.
- **Desktop app:** *Copy ignore comment* (the exact comment and the line to
  paste it above), *Open file* for Luau sources, a three-step *Getting
  started* on the start screen, and a "no findings" text that says what was
  checked (or that no handler was found).

### Detection changes in 0.7.0

- **RL001 (unvalidated argument):** a type check only counts when it comes
  before the use; `local n = item.Name` followed by
  `if typeof(item) ~= "Instance" then return end` is reported ("before its
  type check"). Checks inside `print`/`warn`/`error`, `tostring(x)` and the
  message argument of `assert` no longer count. `if not typeof(x) == "T"`
  is reported as a broken guard (`not` binds before `==`, so it never
  rejects anything). An equality on one element (`x[1] == "sword"`) checks
  that element only. Validator names are matched on whole words
  (`checkAmount`, `isValidSlot`; not `checkpointReached`, `validity`). A
  validator called on `...` (`t.tuple(...)`) validates the locals unpacked
  from `...`. Reports where the value never leaves the handler (a wrong
  type only makes it throw) are notes marked "low impact". RL001 is not
  repeated when RL004 reports the same argument on the same line.
- **RL002 (NaN/infinity):** numbers that are only compared or used as table
  keys are no longer reported (`Rewards[day]` with a checked result).
- **RL003 (Instance ownership):** damage to a client-chosen target
  (`hum:TakeDamage(...)`) needs a distance or hit check; a self-exclusion
  (`hum.Parent == player.Character`), a team check or
  `GetPlayerFromCharacter` is not one. An ownership comparison needs one
  side derived from the sender. `Kick`, `LoadCharacter`, `Teleport*` and
  `BanAsync` on a client-chosen Player without an admin check are reported.
- **RL004 (client value to sink):** client values are followed through
  local aliases and arithmetic, fields of client tables (`data.price`),
  loop variables over client tables, `{...}`/`select`, one level of
  same-file helper functions and Knit `Client:X` -> `self.Server:X`. A
  client value subtracted from player state (or multiplying a server price)
  needs a check that rejects values <= 0; an upper bound alone lets a
  negative amount add currency. A normalised vector (`.Unit`, `.unit`)
  counts as bounded.
- **RL005 (rate limit):** a state flag checked before the work and set
  before any yielding call bounds the handler: attributes
  (`GetAttribute`/`SetAttribute`), `.Value` flags, fields of persistent
  tables, state objects (`:get()`/`:set(true)`) and "already a member"
  checks followed by inserting the sender. A flag reset without a wait is a
  re-entrancy toggle and does not count. A time call that is only logged
  (`print(os.clock())`) is not a rate limit.
- **Handlers:** `function remote.OnServerInvoke(player, x) ... end` (the
  function-declaration form) is recognised.
- **Vendored library tests:** `test`/`tests`/`spec` folders and
  `*.spec.lua(u)`/`*.test.lua(u)` files below a library root (a folder with
  its own `wally.toml` or `default.project.json`, or a `<name>-main` /
  `<name>-master` download) are skipped and counted in the summary
  ("N vendored library test scripts skipped") and in the JSON
  `stats.files_skipped_vendored_tests`.
- **Benchmark:** `tests/bench/*.luau` holds minimal reproductions of every
  false-positive and missed-bug pattern found on the real-world corpus,
  annotated with `--@expect RLxxx` / `--@known-miss RLxxx`;
  `cargo test --test bench` prints a table and fails on any difference.
- Rule docs (`--explain`) describe the new behaviour and link the Roblox
  and DevForum material they are based on.

### Measured (hand-labelled, one reviewer)

On 41 public repositories (18 used in earlier releases, 23 new; another 11
new ones are kept as a held-out set and were not looked at):

| | Findings | True positive | Correct, low impact | False positive |
|---|---|---|---|---|
| 0.6.2 | 132 | 68 | 55 | 9 |
| 0.7.0 | 159 | 85 | 74 | 0 |

0.7.0 removes all 9 false positives and adds 33 findings (21 true
positives, 12 correct but low impact). Of about 12 real bugs in handlers
that 0.6.2 left silent (found by reading about 80 handlers), 0.7.0 reports
4. Not covered yet: damage or currency changed through custom helper
functions, client choices stored without an unlock check, logic bugs in
delegated functions, relays to all clients. The 11 original repositories
of `docs/real-world-check.md`: 46 findings, 27 true positives, 19 correct
but low impact, 0 false positives (0.6.2: 39, 26, 11, 2).

### Install

`cargo install --git https://github.com/Xeltic69/remotelint --tag v0.7.0 --locked remotelint`,
the release zips, or `uses: Xeltic69/remotelint@v0.7.0` in GitHub Actions.
Place files, `--explain` and the desktop app need 0.7.0 (0.4.1 reads a
place file as Luau and reports a parse error).

## [0.6.2] - 2026-12-11 (not released)

Never tagged or released; its changes are part of 0.7.0. New since
0.4.1, in short (details under the versions below):

- **Place and model files:** `remotelint MyGame.rbxl` scans `.rbxl`,
  `.rbxlx`, `.rbxm` and `.rbxmx` saved from Studio, no Rojo needed;
  findings name the instance path (`ServerScriptService.Shop.Handler`).
- **Desktop app `remotelint-gui`** for Windows, macOS and Linux
  (`remotelint-gui-<version>-<platform>.zip`): open or drop a place file,
  script or project folder, filter the findings, read the code and the fix,
  export JSON or SARIF.
- **`--explain <RULE>`** prints what a rule means and how to fix it, with
  Luau code; the text report ends with a fix hint per rule, in colour on a
  terminal.
- **Networking libraries:** server listeners of ByteNet, Blink, Zap,
  Packet, Red, BridgeNet2, Warp, Comm and Net are analysed as handlers.
- **RL005 (rate limit):** guards that bound the work (idempotent creation,
  one-shot flags, per-player caps, admin gates) are recognised, and
  `Instance.new(..).Parent = x` is seen. A Rojo project file can be passed
  as the path (`remotelint default.project.json`).

### Fixed
- RL005 did not count `Health` changes and `.Value` increments as
  state-changing unless a client argument reached the right-hand side, as
  its documentation says it does. `player.leaderstats.Coins.Value += 1000`
  (free currency for anyone firing the remote in a loop),
  `coins.Value = coins.Value + 1000` and `hum.Health = hum.MaxHealth` in a
  handler without a rate limit gave no finding; struct fields such as
  ByteNet's `+= data.amount` neither. Lowering the sender's own health
  (`player.Character.Humanoid.Health = 0`) is still not reported. Golden
  vector `rl005_state.luau`. Real-world rescan: 2 new findings in one
  repository, both correct (docs/real-world-check.md).
- The text report escapes control characters (NUL, ESC, ...) in messages:
  a Luau parse error echoed the offending byte raw to stdout.
- Minimum Rust version: Cargo.toml and the README said 1.85, but the code
  needs 1.88 (let-chains) and the locked dependencies 1.89 (`smol_str`).
  Now 1.89, and CI builds the CLI with that version.
- Desktop app: with `rojo_project` in `remotelint.toml` naming another
  project file than the one opened, the exported JSON lacked the CLI's
  warning that the opened file is scanned with its own project.
- README: the accuracy figures were recounted for 0.6.2 (37 of 39 findings
  correct, 26 true positives); the 0.5.x table had left out four findings.
  The text report's protection against crafted instance names is described
  precisely (no extra lines, but look-alike text is possible; tools should
  read JSON or SARIF).
- `examples/github-actions-sarif.yml` uses `codeql-action/upload-sarif@v4`
  (GitHub's changelog of 2025-10-28 announced the deprecation of CodeQL
  Action v3 for December 2026).

### Changed
- Desktop app zips contain `LICENSE.txt` and `THIRD-PARTY-LICENSES.txt`
  (every bundled crate with its licence and repository).
- Install instructions, the action example and the SARIF example point to
  v0.6.2. Install from git with the package name:
  `cargo install --git https://github.com/Xeltic69/remotelint --tag v0.6.2 --locked remotelint`.

## [0.6.1] - 2026-12-11 (not released)

Never tagged or released; its changes are part of 0.6.2. No analysis
change since 0.6.0.

### Added
- Library: `rojo::with_display_dir` shows Rojo project paths in the report
  and in warnings relative to a given folder instead of the current
  directory.

### Fixed
- Desktop app: the exported JSON (`rojo_projects`, Rojo warnings) has paths
  relative to the scanned folder, as `cd <folder> && remotelint .` writes
  them. Before, they were relative to the app's current directory, so an
  app started from a file manager wrote absolute paths that include the
  user name.
- Desktop app: the code of a script in a place file opened by a bare name
  (`remotelint-gui MyGame.rbxlx` in its folder) is shown in the detail
  pane; paths given on the command line are made absolute.
- Desktop app: *Include client scripts* is disabled while a scan runs, and
  a result scanned with the other setting is scanned again. Opening a path
  that cannot be scanned (for example with a broken `remotelint.toml`)
  keeps the previous target, its result and the Recent list. When several
  files are dropped, the status bar says that only the first is scanned.
- Desktop app: `--internal-decode-place=<file>` (the child-process place
  decoder) accepts paths that are not valid Unicode, like the CLI; the flag
  without `=<file>` or with other text after it is a usage error with a
  matching message (before: "the path is not valid Unicode").
- Desktop app on Windows: `remotelint-gui --version` without a redirected
  output attaches to the parent console instead of writing nowhere.
- README: macOS Sequoia needs *System Settings > Privacy & Security > Open
  Anyway* for the non-notarized app (Control-click > *Open* no longer
  works); Linux file dialogs need the XDG desktop portal or `zenity`; Rokit
  does see the desktop app zips as compatible and prefers the CLI zip by
  name (the 0.6.0 entry said the names avoid Rokit's keywords). Install
  instructions and the action example move from v0.4.1 to v0.6.1 only
  once the v0.6.1 release exists.

## [0.6.0] - 2026-12-11 (not released)

Never tagged or released; its changes are part of 0.6.1. It also contains
the changes listed under [0.5.0].

### Added
- Desktop app `remotelint-gui` (optional, in the new `gui/` workspace
  member; egui/eframe 0.38, Rust 1.95+): open a place/model file, a Luau
  script or a Rojo project folder with buttons or drag and drop, scan it on
  a background thread with progress and cancel, then sort and filter the
  findings (severity, rule, search), see the code around each finding with
  the fix hint and the `--explain` text, copy a finding, and export the
  report as JSON or SARIF (the same bytes as the CLI). `remotelint.toml` in
  the scanned folder is used. No console window on Windows; light/dark
  follows the system. Release zips `remotelint-gui-<version>-win-x64.zip`,
  `-mac-arm64.zip`, `-mac-x64.zip` (app bundle) and `-lin-x64.zip`. Aftman
  ignores them (no OS keyword it knows); Rokit sees them as compatible but
  prefers the CLI zip by name, so both still install the CLI (see the
  comment in `.github/workflows/release.yml`). README:
  "Desktop app".
- Library: `lint_roots_with_progress` (progress callback that can stop the
  scan; same report as `lint_roots_with_decoder`), `ScanProgress`,
  `Rule::explain` (the `--explain` text) and the `subprocess` module (the
  child-process place decoder, `decode_in_child`,
  `decode_in_child_cancellable`, `decode_to_json`), moved out of the CLI.

### Changed
- The repository is a Cargo workspace. The CLI's dependencies are
  unchanged; installing from git needs the package name:
  `cargo install --git https://github.com/Xeltic69/remotelint --tag v0.6.1 --locked remotelint`.

### Fixed
- RL005: `if isAdmin(player) then return end` (admins leave, every other
  player runs the work) no longer counts as an admin gate.
- RL005: an idempotent-creation guard (`if not x:FindFirstChild("Buff")`)
  only counts when the guarded code parents an Instance with that literal
  name (or class, for `FindFirstChildOfClass`/`WhichIsA`) to `x`.
  `if not workspace:FindFirstChild("NeverExists") then ... end` and a loop
  creating unnamed parts are reported again.
- RL005: a per-player cap only counts when the handler changes the count
  (`SetAttribute` with the same key, `table.insert`, `count += 1`, parenting
  into the counted Instance), and the limit must be a name or field, not a
  call or arithmetic (`math.max(1, 0) + 1e9`). `hum.Health < hum.MaxHealth`
  and a `GetAttribute` count that is never written back are reported again.
- RL005: a one-shot flag no longer counts when any code in the file resets
  it (for example a `Stop` remote), or when it is set after a call that can
  yield (`DataStore:SetAsync(...)` before `done = true`).
- Several Rojo project files as paths
  (`remotelint a/default.project.json b/game.project.json`): each folder is
  classified with its own project. Before, the first project was used for
  all folders. With `--project` or `rojo_project` naming another file, the
  project-file argument keeps its own project and a warning is printed.
- `lint_roots_with_decoder` (library API): scan roots with a project file
  each.

## [0.5.0] - not released

### Added
- `--explain <RULE>` prints a rule's page (what it reports, why, how to fix
  it with a Luau example); every rule page has a new "How to fix" section,
  and a test checks that each example is itself free of findings.
- The text report ends with a "How to fix" line for each rule that fired.
- `--help` shows three examples (place file, Rojo project, `--explain`).
- Colours in the text report when stdout is a terminal (`--color
  auto|always|never`; `NO_COLOR` / `CLICOLOR` are honoured, and Windows
  consoles get ANSI support or the console API through `anstream`). Piped
  output and `--output` files stay plain.
- A Rojo project file can be passed as the path
  (`remotelint default.project.json`): its folder is scanned with that
  project. Before, the JSON file was parsed as Luau and reported as a parse
  error.
- RL005 recognises guards that bound costly work: idempotent
  `if not x:FindFirstChild("Name")` creation, one-shot flags that the
  handler never resets, per-player caps and admin/developer gates
  ([docs/rules/RL005.md](docs/rules/RL005.md)); golden vector
  `rl005_guards.luau` with look-alikes that are still reported. Three of
  the six RL005 false positives of the real-world check are gone.
- Server listeners of networking libraries are analysed as handlers
  ([docs/libraries.md](docs/libraries.md), checked against each library's
  source): ByteNet `packets.x.listen(function(data, player))` (the Player is
  the **second** parameter), generated Blink/Zap server modules
  (`Net.X.On(fn)`, `Net.X.SetCallback(fn)` and their camelCase/snake_case
  forms), Packet (Suphi) `OnServerEvent`/`OnServerInvoke`, Red 2.0
  `Event:Server():On(fn)` and `local E = require(event):Server(); E:On(fn)`
  (the event must be a `Red.Event(...)` or a required module), BridgeNet2
  `ServerBridge`/`ReferenceBridge` `:Connect`/`:Once`/`.OnServerInvoke`
  (through a local or chained), Warp 1.0 `Warp.Server("X"):Connect` and
  1.1 `Warp.Server().Connect("X", fn)` (chained or through a local), RbxUtil Net `Net:Connect`/
  `ConnectUnreliable`/`Handle` and RbxUtil Comm `BindFunction` and
  `CreateSignal(...):Connect`. Messages name the library
  (`... of the BridgeNet2 handler for ...`, `Packet OnServerEvent handler`).
- Schema-typed libraries (ByteNet, Blink, Zap, Packet; Red through its
  Validate function): RL001 is not reported for their arguments; RL002 is
  not reported either because the schema is not read (float fields can
  still be NaN); RL003 and RL004 are unchanged.
- Calls that also register client listeners (`Net:Connect`, ByteNet
  `listen`, Blink/Zap `On`, `ReferenceBridge`) only count in files without
  client evidence (`LocalPlayer`, `FireServer`, `InvokeServer`,
  `OnClientEvent`, `OnClientInvoke`); generic shapes (`x.listen(fn)` without
  a `ByteNet` name, `.On(fn)` on a module whose require path has no
  segment naming a server module such as `Server` or `ServerNet`; living
  under ServerScriptService or `Observers` does not count) need a
  player-like parameter name. BridgeNet2 `bridge:RateLimit(n)` counts as a
  rate limit for RL005 on `:Connect`/`:Once` handlers (not
  `OnServerInvoke`, which BridgeNet2 does not limit), unless a later
  `bridge:DisableRateLimit()` turns it off. A table counts as Packet only
  when all its fields are Packet objects.
- Golden vectors `tests/vectors/lib_*.luau` per library, with negative
  cases (look-alike objects, client code).
- Roblox place and model files are scanned directly, for Studio-only
  projects without Rojo: `remotelint MyGame.rbxl`. Binary `.rbxl` / `.rbxm`
  and XML `.rbxlx` / `.rbxmx` (format detected from the content), decoded
  with rbx_binary / rbx_xml 3.0.1 and rbx_dom_weak 4.2.0.
- Scripts are classified like the Roblox runtime: `LocalScript` and `Script`
  with RunContext `Client` or `Plugin` are client code; `Script` with
  RunContext `Server` or `Legacy` is server code in every location;
  ModuleScripts follow their enclosing script, else a server Script that
  shares an ancestor below the service with them (a StarterPack Tool, a
  StarterCharacterScripts folder: scanned), else the service
  (ServerScriptService / ServerStorage server, Starter* / ReplicatedFirst
  client, others through the folder-name heuristics). See the README table.
- Findings in place files carry the instance path: text
  `MyGame.rbxl:ServerScriptService.Shop.Handler:4:36: ...`, JSON `instance`
  field (findings and parse failures) and `stats.place_files` /
  `stats.place_files_skipped`, SARIF `logicalLocations` with the place file
  as the artifact and a remotelint-computed
  `partialFingerprints.primaryLocationLineHash` (instance path, rule, script
  line), so that GitHub code scanning does not merge findings of different
  scripts at the same line. Control characters in instance names are escaped
  (`
`); in `exclude` globs a `/` inside a name is written `%2F`.
- Directories: place/model files are scanned too, except in a folder that
  uses a Rojo project (usually build outputs of the same sources; counted
  and reported in the summary, scanned when named explicitly).
- Corrupt, truncated, oversized (over 512 MiB) or too deeply nested files
  (XML `<Item>` depth over 2,000, counted with a small tokenizer that skips
  comments, CDATA and processing instructions) and files whose script
  instance paths are too long (over 8 KiB for one script or 8 MiB in total)
  are reported as not analysed (exit code 1). The CLI decodes each place file
  in a child process (`--internal-decode-place=FILE`, hidden), so a decoder
  crash or impossible allocation cannot abort the scan; the child is killed
  after 300 s (`REMOTELINT_DECODE_TIMEOUT`) or 3 GiB of output, and decoder
  panics are reported as one `internal error in the place file decoder: ...`
  message without panic-hook output.
- Library: `remotelint::place` (`extract_scripts`, `classify`),
  `lint_paths_with_decoder`, `scan::collect`; `Finding` and `ParseFailure`
  have a new `instance` field.

### Changed
- **Breaking (library API):** `scan::collect_files` is replaced by
  `scan::collect`, which also returns place files and the number skipped in
  Rojo folders; `Report` has new public fields (`place_files`,
  `place_files_skipped`) and `Finding` new public fields (`instance`,
  `script`), so code that builds these structs with literals must be
  updated. The CLI and the JSON/SARIF formats only gain fields; the next
  release is therefore 0.5.0, not 0.4.2.
- The text summary is rewritten for people: `3 findings in 1 script
  (2 warnings, 1 note)` and `Scanned 2 scripts: 3 server handlers analysed,
  1 client script skipped`, with plural forms, an explanation of handlers
  that could not be analysed, and a hint when no handler was found. Scripts
  that read the text summary need updating; JSON and SARIF are unchanged.
- `--list-rules` aligns the level column and points to `--explain`.

### Fixed
- RL005 missed costly calls inside an assignment target:
  `Instance.new("Part").Parent = workspace` and `x:Clone().Parent = y` were
  not counted (the rule page's own example was not reported). One new
  finding in the real-world check (correct, low impact).

## [0.4.1] - 2026-12-10

No change to the analysis; this release is about installing.

### Added
- Prebuilt binaries on every GitHub release, no Rust needed: Windows x86_64,
  Linux x86_64 and aarch64 (static musl), macOS x86_64 and aarch64. Assets
  are `remotelint-<version>-<os>-<arch>.zip` with the binary at the zip root,
  so `rokit add Xeltic69/remotelint` and `aftman add Xeltic69/remotelint`
  pick the right one, plus a `remotelint-<version>-sha256sums.txt`. Built and
  published by `.github/workflows/release.yml` on every `v*` tag.
- Composite GitHub Action (`uses: Xeltic69/remotelint@v0.4.1`): installs the
  release binary for the runner, verifies its checksum, puts it on `PATH` and
  optionally runs remotelint with the `args` input.

### Changed
- `examples/github-actions-sarif.yml` downloads the prebuilt Linux binary
  instead of compiling remotelint with `cargo install` in every CI run.
- README: install with Rokit, Aftman, direct download or Cargo.
- Release builds use LTO and are stripped; the Windows binary links the C
  runtime statically (no VC++ redistributable needed).

## [0.4.0] - 2026-12-10

### Changed
- Files that cannot be parsed or read now make the exit code 1 (they were
  reported but the run passed, so a syntax error or parser gap silently hid
  every handler in that file from CI). `--allow-parse-errors` restores the old
  behaviour; `--fail-on never` still always exits 0.

### Fixed
- A file that crashed the parser (full_moon 3.1 hits `unreachable!` when a
  `::` type assertion is followed by a tokenizer error, e.g. `r=r::e\`) aborted
  the whole scan with "internal panic" (exit 2). Such a file is now reported as
  not analysed and the scan continues. Any panic while analysing one file is
  handled the same way, and `lint_source` never panics.
- A long operator chain overflowed the stack and killed the process without a
  message (300,000 `+` in one expression on the CLI, about 2,000 for a library
  caller on a 2 MiB thread). `lint_source` now parses on its own 64 MiB thread
  and reports expressions with more than 10,000 operators as not analysed.
- Long comparison chains (`a == a == a ...`) took super-linear time: 2,000
  operators took 22 s, 4,000 more than 100 s. Comparison operands nested more
  than 32 operators deep are no longer walked for checks; 10,000 now take
  under 1 s.
- A UTF-8 byte order mark at the start of a file (common from Windows editors)
  made the file a parse error; it is now ignored.
- Writing the report to a closed pipe (`remotelint | head`) no longer panics.

### Added
- Seeded, dependency-free fuzz test (`tests/fuzz.rs`): generated handler
  sources over the known handler shapes, checks and sinks, plus mutated
  variants. 500,000 inputs (two seeds) ran without a panic after the fixes.
- CLI test with a hostile folder (binary file, BOM, broken syntax, parser
  crash) and robustness tests for deep nesting on a small stack.

## [0.3.2] - 2026-12-10

### Fixed
- A length check on the source of a `tonumber` alias (`#amount > 5`,
  `string.len(amount) > 5`) no longer bounds the alias: `"-9999"` is five
  characters. Only bounds on the source value (`amount > 5`, `math.clamp`,
  lookups, number validators) carry over. RL004 is reported on the alias again.
- A non-number `t` validator on the source (`t.string(amount)`) no longer makes
  the alias finite and bounded; RL002 and RL004 are reported on it. `t.number*`
  and `t.integer` checks still carry over.
- A `tonumber` alias declared inside an `if`/`do`/loop block is no longer
  tracked when its name is also used outside that block (false RL002/RL004 on
  an unrelated variable).
- `tonumber(s, base)` with a literal base other than 10 is treated as finite
  (Luau parses it with `strtoull`); no RL002 on such aliases.
- Instance paths rooted at `workspace`, `game` or `script`, or going through
  `.Parent` (`workspace.Client.Touched`, `script.Parent.Client.X`), are no
  longer analysed as Knit client members.
- A project file named with `--project` or `rojo_project` that is invalid
  (bad JSON, no `tree`, not an object) or missing is now an error (exit code 2)
  instead of a warning with a silent fallback to the name heuristics.
- `rojo_project` in a config file is resolved against the config file's folder,
  not the current directory.
- `examples/github-actions-sarif.yml` installs the current release.

## [0.3.1] - 2026-12-10

### Fixed
- A NaN check on the source of a `tonumber` alias (`if amount ~= amount`) no
  longer makes the alias finite unless the source is also checked to be a
  number: the strings `"nan"` and `"1e999"` pass the check and `tonumber`
  turns them into NaN / infinity. RL002 is reported on the alias again.
- `*.server.lua(u)` files inside a folder named `client` (or another client
  folder) are no longer skipped in heuristic mode (no project file,
  `--no-project`, unmapped or shared mounts), as the 0.3.0 notes promised.
- Knit shapes (`X.Client:Method`, `X.Client.Signal:Connect`) only count as
  handlers in files that use Knit (a `Knit` name or a `CreateService` call).
- Knit `.`-form methods that only take varargs
  (`function S.Client.Buy(...) local self, player, id = ... end`) now skip
  `self`: `player` is the sender, not a client argument.
- A re-declared `tonumber` alias (`local n = tonumber(a); local n = 5`) is no
  longer analysed as client data.
- Rojo lookup matches Rojo: `default.project.jsonc` is found, `--project` /
  `rojo_project` accept a directory, and project files may contain comments,
  trailing commas and a UTF-8 BOM.
- Rojo warnings show the same plain relative path as `rojo_projects` instead
  of the Windows verbatim (`\\?\`) absolute path.

### Documentation
- README: Knit evidence rule, `tonumber` carry-over rule with the Luau source
  reference, and the limitation that modules next to a server Script in a
  `StarterPack` Tool are skipped.

## [0.3.0] - 2026-12-10

### Added
- Rojo project support: `default.project.json` in the scanned folder or its
  parents (up to the repository root), or `--project <file>` /
  `rojo_project = "..."`, decides which folders are client code. `$path`s mounted
  under `StarterPlayer`, `StarterGui`, `StarterPack` or `ReplicatedFirst` are
  skipped; `ServerScriptService` and `ServerStorage` mounts are always scanned
  even when a folder is named `client`. `*.server.lua(u)` files are never
  skipped (a Legacy Script runs in server containers such as Workspace, where
  characters and equipped Tools live).
  `--no-project` / `ignore_rojo_project = true` restore the name heuristics.
  JSON output gains `rojo_projects` and `warnings`; the text summary names the
  project file. `$path` objects (`{ "optional": "..." }`) are supported.
- Knit services: `function Service.Client:Method(player, ...)`,
  `function Service.Client.Method(self, player, ...)`,
  `Service.Client.Method = function(self, player, ...)` and RemoteSignal
  listeners `self.Client.Signal:Connect(fn)` are analysed as server handlers.
- `local n = tonumber(arg)` (also `tonumber(arg) or default`) aliases are
  tracked: `n` gets RL002 (NaN/infinity) and RL004 checks.
- `local a, b = select(2, ...)` binds varargs by position.
- Golden vectors `handlers_knit` and `handlers_aliases`; Rojo fixture
  `tests/data/rojo-place` with CLI tests.

### Changed
- `Report` (library) has new fields `rojo_projects` and `warnings`;
  `scan::collect_files` takes an optional `RojoProject`.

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
