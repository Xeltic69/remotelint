# remotelint

[![CI](https://github.com/Xeltic69/remotelint/actions/workflows/ci.yml/badge.svg)](https://github.com/Xeltic69/remotelint/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Xeltic69/remotelint?sort=semver)](https://github.com/Xeltic69/remotelint/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Find RemoteEvent and RemoteFunction handlers that trust the client, before exploiters do.**

Exploiters can fire any remote with any arguments, as often as they like.
remotelint reads the server scripts of your Roblox game (a place file saved
from Studio, or a Rojo project) and points at handlers that use client
values without checking them: arguments without a type check, numbers
without a NaN check, Instances changed without an ownership check, client
values flowing into damage, currency, DataStores or positions, costly
handlers without a rate limit, and `InvokeClient` on the server. It is one
small binary: no Studio plugin, nothing runs inside your game, and it works
in CI.

## Getting started in 2 minutes

**No terminal?** Download `remotelint-gui-<version>-win-x64.zip` (or the Mac
or Linux one) from the
[latest release](https://github.com/Xeltic69/remotelint/releases/latest),
unzip it, start `remotelint-gui.exe`, and drop your place file onto the
window (Studio: *File > Save to File As...*, `.rbxl`). Click a finding to see
the code, how to fix it, and a *Copy ignore comment* button for findings
that are wrong. Nothing is uploaded and nothing runs inside your game. More:
[Desktop app](#desktop-app).

**With a terminal:**

**1. Install** with [Rokit](https://github.com/rojo-rbx/rokit), run in your project folder:

```sh
rokit add Xeltic69/remotelint
```

No Rokit? Download the zip for your system from the
[latest release](https://github.com/Xeltic69/remotelint/releases/latest)
(Windows, macOS, Linux), unzip it and run `remotelint` (`remotelint.exe`)
from a terminal, or drag a place file onto `remotelint.exe` (the window
stays open until you press Enter). More options: [Install](#install).

**2. Scan** a place file (Studio: *File > Save to File As...*, `.rbxl` or
`.rbxlx`) or a Rojo project:

```sh
remotelint MyGame.rbxl      # a place or model file, no Rojo needed
remotelint                  # a Rojo project: run it next to default.project.json
remotelint --explain RL002  # what a rule means and how to fix it, with Luau code
remotelint --init           # write a commented remotelint.toml to edit
```

Place files, `--explain` and the desktop app need 0.7.0 or later (0.4.1
and older read a place file as Luau and report a parse error).

**3. Read the output** ([`examples/rojo-game`](examples/rojo-game)):

```text
$ remotelint
src/server/Shop.server.luau:8:1: note[RL005/missing-rate-limit] OnServerEvent handler for `Remotes.Buy` does costly or state-changing work (value change) with no visible rate limit or debounce (medium confidence)
src/server/Shop.server.luau:13:42: warning[RL002/number-not-finite] number argument `amount` is used without a NaN/infinity check (`amount ~= amount` or math.isfinite); NaN passes every range check (medium confidence)
src/server/Shop.server.luau:42:2: warning[RL003/instance-without-ownership] client-supplied Instance `tool` is modified (assignment to `tool.Parent`) without an ownership check (IsDescendantOf, GetPlayerFromCharacter, owner comparison with the sender) (high confidence)

How to fix:
  RL002 number-not-finite            reject NaN and infinity, e.g. `if not math.isfinite(amount) then return end`
  RL003 instance-without-ownership   check that the Instance belongs to the sender, e.g. `if not tool:IsDescendantOf(player.Character) then return end`
  RL005 missing-rate-limit           keep a per-player timestamp and return early when the last call was too recent (`os.clock()`)
  Examples: `remotelint --explain RL002` or https://github.com/Xeltic69/remotelint/blob/main/docs/rules/RL002.md
  Your own check or rate-limit function is not recognised? List it under `validators / rate_limiters` in remotelint.toml (`remotelint --init` writes one).
  A wrong finding? Put `-- remotelint-ignore: RL002` (the rule ID) on the line above it.

3 findings in 1 script (2 warnings, 1 note)
Scanned 2 scripts: 3 server handlers analysed, 1 client script skipped
Client/server folders from Rojo project: default.project.json
```

* Each line is `script:line:column: level[rule] message`. In a place file
  the script is its path in the game tree:
  `MyGame.rbxl:ServerScriptService.Shop:12:5`.
* **error**: a client value reaches damage, health or currency directly.
  **warning**: a missing check that an exploiter can use. **note**: a
  missing rate limit, the least precise rule; review it rather than trusting
  it blindly.
* *How to fix* gives one line per rule; `remotelint --explain <rule>` (or the
  [rule pages](docs/rules)) shows a complete Luau example.
* Exit code `0`: nothing found, `1`: findings (or scripts that could not be
  parsed), `2`: wrong arguments or config. Colours are used in a terminal
  only (`--color never`, or set `NO_COLOR`, to turn them off).
* LocalScripts and client folders are skipped: exploiters control the
  client anyway, so only server code is checked.
* A wrong finding? Add `-- remotelint-ignore: RL005` above the line, or see
  [Suppression and configuration](#suppression-and-configuration). Your
  own validator or rate limiter is not recognised? `remotelint --init`
  writes a `remotelint.toml` to list it in.

## How accurate is it?

Measured on public open-source Roblox games, every finding read in the
source and labelled by hand: TP (really abusable or a real missing guard),
low impact (the claim is true, the effect is small, often "a wrong type only
makes the handler throw") or FP (the claim is wrong). "Factually correct" is
TP plus low impact; "abusable" is TP alone.

**Second independent test of 0.8.0 on unseen games (the honest number).**
A tester who did not write any of the 0.8 changes scanned 28 public
repositories nobody had looked at (29 were listed; one had no usable commit
and was skipped) with the released 0.7.0 and the 0.8.0 build, and labelled
every finding of both from the source. This measures the build **before** the
fixes listed below.

| Build | Findings | TP | Low impact | FP | Factually correct | Abusable (TP) |
|---|---:|---:|---:|---:|---:|---:|
| 0.8.0 | 97 | 8 | 61 | 27 | 71% | 8% |
| 0.7.0 (same repositories) | 66 | 6 | 44 | 16 | 76% | 9% |
| 0.8.0 without place-file twins | 82 | 8 | 46 | 27 | 66% | 10% |
| 0.7.0 without place-file twins | 57 | 6 | 35 | 16 | 72% | 11% |

(One more 0.8.0 finding is "unclear".) By confidence (0.8.0):

| Confidence | Findings | TP | Low impact | FP | Abusable (TP) |
|---|---:|---:|---:|---:|---:|
| high | 14 | 3 | 8 | 3 | 21% |
| medium | 61 | 4 | 34 | 22 | 7% |
| low | 22 | 1 | 19 | 2 | 5% |

By rule (0.8.0, TP / low impact / FP): RL001 33 findings (1 / 25 / 7), RL002
16 (1 / 1 / 14), RL003 12 (1 / 7 / 3, one unclear), RL004 5 (1 / 1 / 3), RL005
29 (4 / 25 / 0), RL006 2 (0 / 2 / 0). There was no finding at `error`
level, so the precision of errors is still unmeasured.

What this says, without rounding it up:

* **0.8.0 is not better than 0.7.0 on unseen games.** It reports 31 more
  findings and is slightly less precise. The 33 findings only 0.8.0 reports
  hold 2 abusable bugs, 17 low impact findings and 13 false positives; the 2
  findings only 0.7.0 reports were both false positives that 0.8.0 fixed.
  Net: +2 abusable bugs, +17 low impact, +11 false positives.
* **"High" confidence is not a reliable "real bug" signal.** 3 of 14 high
  findings (21%) are abusable and 3 are wrong, not the 80% an earlier
  calibration showed on the findings it was written from. High is still
  better than medium (7%), but most high findings are "a wrong type only
  makes the handler throw".
* **RL002 is the weakest rule**: 14 of 16 findings are wrong. 12 of them
  come from one idiom (`x ~= math.floor(x)`, `x % k ~= 0`) that rejects NaN
  but was not recognised, and the same holds for 0.7.0.
* About 8% of findings are really abusable and 71% are factually correct.
  Treat the output as a list of places to read, not as a list of bugs.
* Reading unflagged handlers (about 105 handlers read; at least 5 per
  repository in only 9 of the 28) found real bugs that are not reported, so
  a quiet scan is not a clean bill: NaN through
  `math.floor(tonumber(x) or 0)` followed by `<= 0` (unlimited currency), a
  task completed with any id and no proximity check, teleporting to any hide
  spot, a mining remote with no cooldown, a client-chosen free rod tier,
  mounting any player's horse, reading any user's save. One repository
  registers 56 handlers through `Net.onServerInvoke("Name", fn)`; they were
  not analysed and no hint said so.
* On 10 self-written tricky handlers (6 exploitable, 4 safe look-alikes)
  0.8.0 flags 6 of 6 exploits and none of the safe ones; 0.7.0 flags 3 of 6
  and 1 safe one. Those were written by the tester after the earlier test,
  so the shapes they cover work; the unseen games showed idioms nobody had
  thought to write.

Caveats: 8 abusable findings is a small number, so every percentage has a wide
margin; one tester labelled everything from the source (a finding is "low
impact" when the claim is true but the effect is small); the 12 RL002 false
positives are one idiom, so the false-positive count is clustered; in 12 of
28 repositories both builds report nothing; findings are doubled when a
repository ships both `src/` and a saved place file of the same scripts (15
such twins, shown in the "without twins" rows); repositories are the default
branch at the listed commit. The method, the per-finding table and the miss
list: [docs/real-world-check.md](docs/real-world-check.md#080-line-second-independent-test-on-28-unseen-repositories).

**After this test, not re-measured.** The fixes were written from general
patterns with own fixtures in `tests/bench/`, without scanning the 28
repositories: the integer idioms (`x ~= math.floor(x)`, `x == math.floor(x)`,
`x % k ~= 0` for any literal k), an accepted range (`if x >= 1 and x <= 10`)
and a NaN check later in the same condition count as NaN checks;
`table.find(serverList, x)` is a membership check; a guard that returns inside
a loop over a literal list of arguments checks all of them; handlers
registered by a call named `onServerInvoke`/`onServerEvent` with a name and a
function are found, and such files count as mentioning remotes; RL001 about
arithmetic or a comparison is never "high" unless the value is also kept.
Whether this raises the share of abusable findings among "high" ones is
unknown until another unseen set is scanned. Not fixed: the real bugs listed
above (they need rules for task or ownership logic that no syntactic check
can state), the duplicate findings of a place file and its source copy, and
RL003 sometimes naming the wrong sink.

**First independent test (26 repositories, now tuning data).** 59 findings:
7 TP, 50 low impact, 2 FP (97% correct, 12% abusable); 0.8.0 matched 0.7.0
there too (same 7 TP and 2 FP, 6 more low impact findings), and 9 real bugs in
unflagged handlers were missed. Those repositories were then used to tune the
confidence levels and detection; the in-sample result of that tuning (80% of
high findings abusable) did not carry over to the unseen set above, so it is
not a quality figure. Numbers by rule and every labelled finding:
[docs/real-world-check.md](docs/real-world-check.md#080-line-independent-check-on-26-unseen-repositories).

**Earlier measurement (0.7.0 pre-release build, 11 held-out repositories).**
41 findings, 15 TP, 21 low impact, 5 FP (88% correct, 37% abusable; 0.6.2:
36, 14, 17, 5). The released 0.7.0 binary gives 36 findings on the same
repositories.
11 of the 15 TP were near-identical unthrottled-`PostAsync` notes from one
repository. The reviewer also found at least 5 serious bugs neither build
reported. The 5 false positives came from general patterns that were fixed
afterwards, each with a self-written reproduction in `tests/bench/`; those 11
repositories were seen during the fixes and are not an independent test of
0.8.0.

**Tuning data (in-sample, overstates accuracy).** On 41 other repositories
used to tune the heuristics 0.7.0 gave 159 findings with 0 FP, and a labelled
sample of 104 tuning repositories (129 findings, 40 unflagged handlers)
drove the 0.8.0 precision pass (RL006 graded by what a silent client
stalls, 826 "high" findings became 11 high; benchmark and test folders
capped at low). Those numbers are upper bounds. Method and per-rule tables:
[docs/real-world-check.md](docs/real-world-check.md#080-line-independent-labels-of-the-tuning-corpus).

It is a heuristic, syntactic check. See [Limitations](#limitations).
Status: **alpha**. Latest release: v0.7.0. This branch is 0.8.0 and is not released yet: the `v0.8.0` tag and release do not exist, so the `--tag v0.8.0` and `@v0.8.0` commands below work only after the release.

## Why this exists / what exists already

Remote validation is the most common Roblox security advice
([Roblox: client-server boundary](https://create.roblox.com/docs/scripting/security/client-server-boundary)),
but the existing tools do not check it statically:

* [selene](https://github.com/Kampfkarren/selene) is a general Lua/Luau linter
  with no remote-validation rules.
* [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp) and the
  [built-in Luau lints](https://luau.org/lint) have no security lints.
* [RemoteGuard](https://github.com/Blixsmh/RemoteGuard) and similar libraries
  validate and rate-limit at **runtime**; they help only where you use them.
* Commercial or AI "safety check" skills work on text, not on a parse tree,
  and are not usable as a CI gate with SARIF.

remotelint fills the gap with a small CI-friendly static check. It complements
(not replaces) a runtime guard layer and code review. It finds every
`OnServerEvent` / `OnServerInvoke` handler, Knit service methods and the
server listeners of Blink, Zap, ByteNet, Packet, Red, BridgeNet2, Warp and
RbxUtil Net/Comm, and writes text, JSON or SARIF 2.1.0 (GitHub code
scanning).

## Install

Every [release](https://github.com/Xeltic69/remotelint/releases) has prebuilt
binaries, no Rust needed: Windows x86_64, Linux x86_64 and aarch64 (static
musl builds), macOS x86_64 and aarch64 (Apple silicon). Each is a zip named
`remotelint-<version>-<os>-<arch>.zip` with the binary at its root, plus a
`remotelint-<version>-sha256sums.txt`. The `remotelint-gui-*.zip` files next to
them are the optional [desktop app](#desktop-app).

**[Rokit](https://github.com/rojo-rbx/rokit)** (recommended for Roblox
projects; pins the version in `rokit.toml`):

```sh
rokit add Xeltic69/remotelint
```

**[Aftman](https://github.com/LPGhatguy/aftman)** (archived; Rokit is its
successor and reads `aftman.toml`):

```sh
aftman add Xeltic69/remotelint
```

**Direct download:** pick the zip for your system from the
[latest release](https://github.com/Xeltic69/remotelint/releases/latest),
unzip it and put `remotelint` (`remotelint.exe` on Windows) on your `PATH`.

**GitHub Actions:** see [GitHub Actions and code scanning](#github-actions-and-code-scanning).

**From source** with Cargo (not published to crates.io; requires Rust 1.89+,
edition 2024):

```sh
cargo install --git https://github.com/Xeltic69/remotelint --tag v0.8.0 --locked remotelint
```

As a library:

```sh
cargo add --git https://github.com/Xeltic69/remotelint remotelint
```

The repository is a Cargo workspace: the CLI and library at the root, the
[desktop app](#desktop-app) in `gui/`. Name the package (`remotelint`) when
installing from git; building or installing the CLI never compiles the
desktop app's dependencies.

## Desktop app

`remotelint-gui` is an optional window for people who do not use a
terminal. It calls the same library as the CLI, so the findings are the
same. Download `remotelint-gui-<version>-<platform>.zip` from the
[latest release](https://github.com/Xeltic69/remotelint/releases/latest):
`win-x64` (Windows), `mac-arm64` (Apple silicon), `mac-x64` (Intel Mac) or
`lin-x64` (Linux, glibc). Unzip it and start `remotelint-gui.exe`,
`remotelint.app` or `remotelint-gui`. The builds are not code-signed:
Windows SmartScreen may ask "Run anyway". On macOS the app is ad-hoc signed
but not notarized, so the first start is blocked: open *System Settings >
Privacy & Security* and click *Open Anyway* next to the message about
`remotelint.app` (since macOS Sequoia, Control-click > *Open* no longer
skips this check:
[Apple](https://developer.apple.com/news/?id=saqachfa)). `rokit add` and
Aftman keep installing the command-line tool: Aftman sees no OS in the
desktop app's zip names and ignores them; Rokit sees them as compatible but
prefers the CLI zip, whose name has fewer extra words (see the comment at
the top of `.github/workflows/release.yml`).

What you see:

- **Start screen:** two big buttons, *Open file…* (a place or model file
  saved from Studio, `.rbxl`, `.rbxlx`, `.rbxm`, `.rbxmx`, or a `.luau` /
  `.lua` script) and *Open folder…* (a Rojo project or any folder with
  scripts). You can also drag a file or folder onto the window (on Windows
  and Linux also onto the program file). *Recent* lists the last eight paths; *Include client
  scripts* also scans LocalScripts (`--include-client`).
- **While scanning:** a progress bar with the file being analysed and a
  *Cancel* button; the window stays usable. Place files are decoded in a
  separate process, like in the CLI, so a broken file cannot crash the app.
- **Results:** a summary line (findings, scripts scanned, handlers, files
  not analysed), then a table of findings with severity, rule, script or
  instance path and line. Click a column header to sort; filter by severity
  and rule with the toggle buttons, or type in the search box. A
  `remotelint.toml` in the scanned folder (the file's folder for a file) is
  used, and the status bar names it.
- **Detail pane:** for the selected finding, the message, file, instance,
  remote and client argument, the code around the line (highlighted), the
  rule's fix hint and the full rule explanation (the same text as
  `remotelint --explain`). *Copy* puts the finding on the clipboard as a
  text line. *Open file* (Rojo and Luau sources) opens the script in the
  program your system uses for `.luau` files. *Copy ignore comment* copies
  `-- remotelint-ignore: <rule> -- reason why this is safe` and says which
  line of which script to paste it above.
- **Not analysed** tab: files and scripts that could not be parsed or read,
  with the reason. A *Warnings* tab appears when a Rojo project could not be
  used or a `remotelint-ignore` comment was not understood.
- *Export JSON…* and *Export SARIF…* save the full report, byte for byte
  what `remotelint --format json|sarif` writes when run in the scanned
  folder (the file's folder for a file): paths are relative to that folder,
  wherever the app was started from.
- **Several files dropped at once:** only the first is scanned, and the
  status bar says so.

Light or dark follows the system setting. From source:
`cargo run --release -p remotelint-gui` (Rust 1.95+; on Linux the usual X11
or Wayland libraries must be installed).

On Linux the *Open file…* / *Open folder…* dialogs (and the message shown
when the window cannot start) use the XDG desktop portal
(`xdg-desktop-portal` with a backend such as `xdg-desktop-portal-gtk` or
`-kde`, part of the usual desktops) and fall back to `zenity`. With neither
installed the buttons do nothing; drag the file onto the window or start
`remotelint-gui path/to/MyGame.rbxl` instead.

On Windows the app has no console, so `remotelint-gui --version` prints to
the console it was started from, or into a pipe
(`remotelint-gui --version | Out-String` in PowerShell).

## Usage

```sh
remotelint                      # scan the current directory
remotelint src                  # scan a Rojo src folder
remotelint default.project.json # scan a Rojo project's folder with that project file
remotelint MyGame.rbxl          # a Studio place file, no Rojo needed
remotelint src -f sarif -o remotelint.sarif
remotelint --list-rules
remotelint --explain missing-rate-limit
remotelint --init               # write a commented remotelint.toml
```

Started by double-clicking `remotelint.exe` in Explorer, it prints how to use
it and waits for Enter instead of closing at once; a place file dropped onto
the exe is scanned and the window stays open until Enter.

Exit codes: `0` no findings at or above `--fail-on` (default `note`, i.e. any
finding), `1` findings or files that could not be analysed, `2` usage/config/I-O
error. `--fail-on never` always exits 0 on success.

The text report is meant for people and may change between versions; use
`--format json` or `--format sarif` in scripts and CI.

A file that cannot be parsed or read is reported (text output, JSON
`parse_failures`, SARIF `toolExecutionNotifications`) and makes the exit code
`1`: a handler in a file that was not analysed is a blind spot, not a pass.
`--allow-parse-errors` reports such files without failing the run; exclude
known-broken files with `exclude` in `remotelint.toml`.

Hostile or malformed input never crashes the scan. A UTF-8 byte order mark is
ignored. A file whose parse triggers an internal error (for example the
full_moon 3.1 crash on a `::` type assertion followed by a stray `\`), or that
has more than 10,000 operators in one expression, is reported as not analysed
and the scan goes on with the next file. A seeded fuzz test
(`tests/fuzz.rs`, `REMOTELINT_FUZZ_ITERS=200000 cargo test --release --test fuzz`)
generates valid and mutated handler sources and checks that no input panics.

## Rules

| ID | Name | Default | Reports |
|---|---|---|---|
| [RL001](docs/rules/RL001.md) | unvalidated-argument | warning | client argument used directly without typeof/type/tonumber/assert/t/validator |
| [RL002](docs/rules/RL002.md) | number-not-finite | warning | number argument used without NaN/infinity check |
| [RL003](docs/rules/RL003.md) | instance-without-ownership | warning | client Instance modified (Destroy, Clone, Parent=, ...) without IsDescendantOf/owner check |
| [RL004](docs/rules/RL004.md) | client-value-to-sink | warning/error | client value reaches TakeDamage, Health, leaderstats/Value, DataStore writes, MarketplaceService, Destroy lookups, CFrame/Position |
| [RL005](docs/rules/RL005.md) | missing-rate-limit | note | costly or state-changing handler without debounce/rate limit |
| [RL006](docs/rules/RL006.md) | server-invoke-client | warning | `RemoteFunction:InvokeClient` on the server |

IDs are stable and never reused. Rule names are accepted wherever IDs are.

### What is a handler

* `X.OnServerEvent:Connect(function(player, ...) end)`, also `:connect`,
  `:Once`, `:ConnectParallel`
* `X.OnServerInvoke = function(player, ...) end`
* handlers passed by name: `local function onBuy(...)`, `local onBuy = function`,
  `function Handlers.buy(...)`, then `:Connect(onBuy)` / `= Handlers.buy`
* [Knit](https://sleitnick.github.io/Knit/docs/services) services: client
  methods `function ShopService.Client:Buy(player, ...)` (Knit binds them to a
  RemoteFunction), the `.`-form with an explicit `self`
  (`function ShopService.Client.Buy(self, player, ...)`,
  `ShopService.Client.Buy = function(self, player, ...)`), and RemoteSignal
  listeners `self.Client.Bought:Connect(function(player, ...) end)`. These
  shapes only count in a file that uses Knit (a `Knit` name, e.g. its
  `require`, or a `CreateService` call), so an unrelated `Api.Client:Get(url)`
  is not taken for a handler.

The first parameter is the sending Player; all later named parameters are
client-controlled.

* Networking libraries (details, source links and what is assumed:
  [docs/libraries.md](docs/libraries.md)):

  | Library | Server shape recognised | Player | Typed |
  |---|---|---|---|
  | [ByteNet](https://github.com/ffrostfall/ByteNet) | `packets.x.listen(function(data, player))` | **2nd** | yes |
  | [Blink](https://github.com/1Axen/blink) | `Net.X.On(function(Player, ...))` | 1st | yes |
  | [Zap](https://github.com/red-blox/zap) | `Net.X.SetCallback(fn)`, `Net.X.On(fn)` | 1st | yes |
  | [Packet](https://devforum.roblox.com/t/packet-networking-library/3573907) | `packet.OnServerEvent:Connect(fn)`, `.OnServerInvoke` | 1st | yes |
  | [Red](https://github.com/red-blox/Red) 2.0 | `Event:Server():On(fn)`, `local E = require(ev):Server(); E:On(fn)` | 1st | Validate fn |
  | [BridgeNet2](https://github.com/ffrostfall/BridgeNet2) | `local b = BridgeNet2.ServerBridge(n)`; `b:Connect(fn)`, `b.OnServerInvoke = fn` (also chained) | 1st | no |
  | [Warp](https://github.com/imezx/Warp) | `Warp.Server("X"):Connect(fn)`, `Warp.Server().Connect("X", fn)` (also through a local) | 1st | no |
  | [Net](https://github.com/Sleitnick/RbxUtil) (RbxUtil) | `Net:Connect("X", fn)`, `Net:Handle("X", fn)` | 1st | no |
  | [Comm](https://github.com/Sleitnick/RbxUtil) (RbxUtil) | `comm:BindFunction("X", fn)`, `comm:CreateSignal("X"):Connect(fn)` | 1st | no |

  For typed libraries the deserializer enforces the declared types, so RL001
  is not reported; RL002 is not reported either (remotelint does not read
  the schema; float fields can still be NaN or infinity), while RL003 and
  RL004 stay. Calls that also register client listeners (`Net:Connect`,
  ByteNet `listen`, Blink/Zap `On`) are skipped in files with client
  evidence (`LocalPlayer`, `FireServer`, ...).

* Handlers wrapped in a call are analysed too:
  `:Connect(RateLimit.wrap(function ... end))`, `:Connect(guard(onBuy, 1))`,
  nested wrappers. The wrapper may rate-limit, so RL005 is not reported for a
  wrapped handler. If the wrapper also receives a schema-like argument (table
  constructor, call, or a name containing `schema`/`validat`, e.g.
  `Net.validated(t.tuple(t.string), function ... end)`), the arguments are taken
  as validated by the wrapper. Plain names, numbers and member accesses such as
  `guard(onBuy, cooldown)` are not schemas. A wrapper call with
  no function literal or name inside stays "unresolved".
* Arguments received through varargs are tracked when they are named in the
  handler body: `function(player, ...) local item, amount = ... end`, also
  `local item, amount = select(2, ...)`. With
  `function(...)` only, the first vararg is the sending Player. Closures
  nested in the handler have their own `...` and are not attributed to it.
* `local n = tonumber(amount)` (or `tonumber(amount) or 0`) makes `n` a
  client-derived number: tonumber checks the type but `tonumber("nan")` is
  NaN, so `n` needs its own NaN check (RL002) and bounds before sinks (RL004).
  A bounds check on the value of `amount` (`amount > 5`, `math.clamp`, a
  table lookup, a number validator such as `t.number`) carries over to `n`
  (comparing a string with a number throws); a length check (`#amount > 5`,
  `string.len`) or a non-number validator (`t.string`) does not: `"-9999"` is
  five characters. A NaN check on `amount` only carries over when `amount` is
  also checked to be a number (`typeof(amount) == "number"`): the strings
  `"nan"` and `"1e999"` pass `amount ~= amount`, and Luau's `tonumber` parses
  them with `strtod` (`luai_str2num` in
  [lnumutils.h](https://github.com/luau-lang/luau/blob/master/VM/src/lnumutils.h),
  used by `luaO_str2d`)
  into NaN and infinity. `tonumber(amount, base)` with a literal base other
  than 10 parses digits with `strtoull` (`luaB_tonumber` in
  [lbaselib.cpp](https://github.com/luau-lang/luau/blob/master/VM/src/lbaselib.cpp))
  and is treated as finite. A later `local n = ...` re-declaration ends the
  alias; an alias declared inside an `if`/`do`/loop block whose name is also
  used outside that block is not tracked.

## Suppression and configuration

```lua
humanoid:TakeDamage(damage) -- remotelint-ignore: RL004
-- remotelint-ignore: unvalidated-argument, RL002
print(slot.Name)
-- remotelint-ignore-file: RL005
```

A line comment applies to its own line and the next line; without a rule list
it suppresses all rules there. Text after the rule list is a reason for the
next reader:

```lua
-- remotelint-ignore: RL005 -- fired once per round by the server's own timer
```

A comment that names an unknown rule (`RL05`) suppresses nothing and is
reported as a warning (`warning: Shop.server.luau:12: suppression comment:
unknown rule ...`), so a typo never hides a real finding. A missing colon
(`-- remotelint-ignore RL005`) is read as the rule list and also warned
about. In a place file, add the comment in Studio and save the file again.
In the desktop app, *Copy ignore comment* in the detail pane copies the
exact comment and says which line to paste it above.

`remotelint --init` writes a commented `remotelint.toml` with every option
(it never overwrites an existing file).

`remotelint.toml` (current directory, or `--config <file>`), see
[`examples/remotelint.toml`](examples/remotelint.toml):

```toml
validators = ["Guard.number", "isValidItem"]   # count as full validation
rate_limiters = ["RateLimiter.consume"]       # silence RL005
sinks = ["removeMoney=decrease", "*.damage=always"]  # your own money/damage helpers (RL004)
listeners = ["NetworkGuard.Listen"]           # your own handler registration wrappers
decoders = ["Codec.read*"]                     # a value that passes through one stays the client's
exclude = ["**/Vendor/**"]                     # globs relative to the scanned root
client_dirs = ["UI"]                           # extra client-only folder names
include_client = false
min_confidence = "low"                         # low / medium / high: hide uncertain findings
[rules]
RL005 = "off"                                  # off / note / warning / error
```

### Client and server folders

With a Rojo project file, the folder mapping comes from the project
([Rojo project format](https://rojo.space/docs/v7/project-format/)):
`default.project.json` or `default.project.jsonc` (Rojo's
`DEFAULT_PROJECT_NAMES`) in the scanned folder or one of its parents (up to
the repository root), or the file given with `--project <file>` /
`rojo_project = "..."` (a directory means its default project file, as in
Rojo; in a config file a relative path is resolved against the config file's
folder). A project file named with `--project` or `rojo_project` that is
missing or unusable (invalid JSON, no `tree`) is an error (exit code 2); an
unusable auto-detected `default.project.json` only gives a warning and the
scan falls back to the folder-name heuristics. A project file given as a
path (`remotelint a/default.project.json b/game.project.json`) applies to its
own folder only; it wins over `--project` / `rojo_project` for that folder,
with a warning. Like Rojo, comments and trailing commas (JSONC) are accepted. Each `$path` (string or `{ "optional": "..." }`) is
classified by the service it is mounted under:

| Mounted under | Treatment |
|---|---|
| `StarterPlayer` (`StarterPlayerScripts`, `StarterCharacterScripts`), `StarterGui`, `StarterPack`, `ReplicatedFirst` | client: skipped, except `*.server.lua(u)` |
| `ServerScriptService`, `ServerStorage` | server: scanned even inside a folder named `client`, except `*.client.lua(u)` |
| anything else (`ReplicatedStorage`, `Workspace`, ...) or not mounted | folder-name heuristics below |

`*.server.lua(u)` files are never skipped, with or without a project file: a Script with the Legacy run
context runs in server containers such as Workspace, where characters and
equipped Tools live, and a Script with RunContext Server can run in more places
([script locations](https://create.roblox.com/docs/scripting/locations)), so
remotelint errs on the side of scanning them. Only place
projects (root `$className` `DataModel`) are classified; nested
`*.project.json(c)` `$path`s are not followed. `--no-project` (or
`ignore_rojo_project = true`) uses the name heuristics only.

Without a project file, or for unmapped paths, skipped by default: folders named `client`, `clients`, `StarterPlayer`,
`StarterPlayerScripts`, `StarterCharacterScripts`, `StarterGui`,
`StarterPack`, `ReplicatedFirst` (case-insensitive) except `*.server.lua(u)`
files, files ending in `.client.lua(u)`, and vendor folders (`Packages`, `DevPackages`,
`ServerPackages`, `_Index`, `node_modules`, `roblox_packages`, `.git`, `target`).

### Place and model files (Studio, no Rojo)

remotelint reads Roblox place and model files directly, so Studio-only
projects can be checked without Rojo: `remotelint MyGame.rbxl`. Binary
`.rbxl` / `.rbxm` and XML `.rbxlx` / `.rbxmx` are supported (the format is
detected from the content), decoded with
[rbx_binary and rbx_xml](https://github.com/rojo-rbx/rbx-dom) 3.0. Every
`Script`, `LocalScript` and `ModuleScript` is read from its `Source`
property and classified like the Roblox runtime does
([script types and locations](https://create.roblox.com/docs/scripting/locations),
[`Enum.RunContext`](https://create.roblox.com/docs/reference/engine/enums/RunContext):
Legacy = 0, Server = 1, Client = 2, Plugin = 3):

| Script | Runs (Roblox) | remotelint |
|---|---|---|
| `LocalScript` | client only | skipped (client) |
| `Script`, RunContext `Client` | client (ReplicatedStorage, StarterPlayerScripts, StarterCharacterScripts, ...) | skipped (client) |
| `Script`, RunContext `Plugin` | Studio plugins only | skipped (client) |
| `Script`, RunContext `Server` | server, from any location including ReplicatedStorage | scanned |
| `Script`, RunContext `Legacy` (default) | server, only in server containers (Workspace incl. characters and Tools in them, ServerScriptService); not in ServerStorage or ReplicatedStorage | scanned in every location |
| `ModuleScript` inside a `Script` / `LocalScript` | wherever that script runs | like that script |
| `ModuleScript` that shares an ancestor below the service (a Tool, a Model, a folder) with a server-run `Script` | where it is required, e.g. by that Script once a StarterPack Tool is equipped or a StarterCharacterScripts copy is in the character | scanned, in any service |
| `ModuleScript` under ServerScriptService or ServerStorage | server (never replicated) | scanned |
| `ModuleScript` under StarterPlayer, StarterGui, StarterPack, ReplicatedFirst | client | skipped (client) |
| `ModuleScript` elsewhere (ReplicatedStorage, Workspace, ...) | where it is required | scanned unless an ancestor is named like a client folder (`Client`, `StarterGui`, ... or `client_dirs`) |

A Legacy Script can never run on a client, so it is server code wherever it
is stored; one in ServerStorage or ReplicatedStorage is usually a template
cloned into Workspace at runtime, and one in a StarterPack Tool runs once the
Tool is equipped. This is the same rule as "`*.server.lua(u)` is never
skipped" for Rojo folders, and the ModuleScript rules match the Rojo service
mapping above. Disabled scripts (`Enabled = false`) are scanned as well, since
they can be enabled at runtime. `--include-client` scans every script.
Scripts under a vendor folder (`Packages`, `_Index`, ... as above) are always
skipped. `exclude` globs are matched against the instance path with `/`
(`ServerScriptService/Vendor/**`); a `/` inside an instance name is written
`%2F` there, so a Folder named `Tests/Unit` is matched by
`ServerScriptService/Tests%2FUnit/**`, not by `ServerScriptService/Tests/**`.
A glob that matches the place file's path excludes the whole file from
directory scans; like any file, a place file named on the command line is
always scanned.

The "beside a server Script" row is deliberately broad: a Legacy Script in
StarterPlayerScripts never runs, but its sibling ModuleScripts are scanned
anyway, matching the "Legacy Scripts are scanned in every location" rule.

Findings name the place file, the instance path (like
`Instance:GetFullName()` without `game`; control characters in names such as
newlines are escaped, `\n`, so a crafted name cannot add report lines; it
can still contain text that looks like a finding, so tools should read
`--format json` or `sarif`, not the text report) and
the line and column inside the script's source:

```text
MyGame.rbxl:ServerScriptService.Shop.Handler:4:36: warning[RL002/number-not-finite] number argument `amount` is used without a NaN/infinity check ...
```

* JSON: `path` is the place file, `instance` the instance path (also on
  `parse_failures` entries); `stats` has `place_files` and
  `place_files_skipped`.
* SARIF: the artifact (`physicalLocation.artifactLocation`) is the place file
  and the script is a `logicalLocations` entry (`fullyQualifiedName` =
  instance path, `kind: "module"`). The `region` gives the line and column
  inside that script's source, not inside the place file; the message also
  names the script so that GitHub code scanning shows it. GitHub identifies
  alerts by `ruleId` and `partialFingerprints.primaryLocationLineHash` only
  ([SARIF support for code scanning](https://docs.github.com/en/code-security/reference/code-scanning/sarif-files/sarif-support)),
  and `github/codeql-action` would compute that hash from the place file's
  bytes at the script line
  ([src/fingerprints.ts](https://github.com/github/codeql-action/blob/main/src/fingerprints.ts)),
  merging findings in different scripts. remotelint therefore sets
  `primaryLocationLineHash` itself for these results (a hash of the instance
  path, the rule and the script line without whitespace, plus an occurrence
  count); the upload keeps it and may log "found existing inconsistent
  fingerprint value".

Directories: place and model files found while scanning a directory are
decoded too, unless the directory uses a Rojo project. In a Rojo project a
committed `.rbxl` is usually a `rojo build` output of the same sources (or an
asset), and scanning it would report every finding twice; such files are
counted as "skipped in Rojo project folders" in the summary. Name a place
file on the command line to scan it in any case.

A file that cannot be decoded (corrupt, truncated, not a place file, larger
than 512 MiB, more than 2 GiB of decompressed chunks, `<Item>`s nested more
than 2,000 deep in an XML file, a script whose instance path is longer than
8 KiB, instance paths of all scripts longer than 8 MiB together) is reported
as not analysed and makes the exit code 1, like a Luau parse error. The path
limits keep a small file with a deep hierarchy from producing a huge report
(every finding repeats the instance path). The CLI decodes each place file
in a child process (`remotelint --internal-decode-place=FILE`), so a crafted
file that makes the decoder request an impossible allocation (rbx_binary
sizes some buffers from counts in the file) only ends that child; the child
is killed after 300 s (environment variable `REMOTELINT_DECODE_TIMEOUT`, in
seconds) or when it prints more than 3 GiB. Library callers of `lint_paths`
decode in-process; use `lint_paths_with_decoder` to isolate decoding.

## Library usage

```rust
use remotelint::{Config, lint_paths, lint_source, output};

let report = lint_source(source, "Shop.server.luau", &Config::default())?;
for f in &report.findings {
    println!("{}:{} {} {}", f.line, f.column, f.rule_id, f.message);
}

let all = lint_paths(&["src".into()], &Config::default());
let sarif = output::to_sarif(&all); // serde_json::Value
```

See [`examples/library.rs`](examples/library.rs) (`cargo run --example library`).

## GitHub Actions and code scanning

[`examples/github-actions-sarif.yml`](examples/github-actions-sarif.yml)
downloads the prebuilt Linux binary (no Rust toolchain or compile step),
writes SARIF and uploads it with `github/codeql-action/upload-sarif`. Rules
carry a `security-severity` property so GitHub shows severities.

The repository is also a composite action that installs the release binary
for the runner (Linux, macOS or Windows; x86_64 or arm64), checks it against
the release checksums and puts it on `PATH`:

```yaml
- uses: Xeltic69/remotelint@v0.8.0
  with:
    # optional: run remotelint right away; omit to only install it
    args: src --format sarif --output remotelint.sarif --fail-on never
```

Inputs: `version` (default: the version of the ref you use, `0.8.0` for
`@v0.8.0`) and `args`. Output: `version`. Pin a release tag; there is no
moving `v0` tag.

## Supported specs and formats

* Luau syntax as parsed by [full_moon](https://github.com/Kampfkarren/full-moon)
  3.1 with the `luau` feature ([Luau syntax](https://luau.org/syntax)).
* [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html)
  (OASIS Standard). The output is validated in tests against the official
  [errata01 JSON schema](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json).
  Columns use `columnKind: unicodeCodePoints`; URIs are relative with
  `uriBaseId: %SRCROOT%`.
* Roblox behaviour referenced by the rules:
  [client-server boundary](https://create.roblox.com/docs/scripting/security/client-server-boundary),
  [remote events and callbacks](https://create.roblox.com/docs/scripting/events/remote).

## Tested against

Real-world check: 11 public open-source Roblox game repositories (1126
server-side files, 184 handlers), every finding reviewed by hand. Full
table: [docs/real-world-check.md](docs/real-world-check.md).

| v0.7.0 | Findings | True positive | Correct, low impact | FP / unclear |
|---|---|---|---|---|
| All rules | 46 | 27 (59%) | 19 (41%) | 0 |
| Without RL005 | 36 | 20 | 16 | 0 |
| RL005 (note) | 10 | 7 | 3 | 0 |

* v0.7.0 on the 11 repositories: the 2 unclear RL005 notes are gone (state
  flags); 11 findings are new: 3 true positives (client data stored in a
  global table, an unbounded client number reaching a projectile velocity
  through a helper, and a client CFrame table that 0.6.2 reported as RL001
  and 0.7.0 as RL004) and 8 correct but low impact (6 of them notes); one
  RL001 is folded into the RL004 on the same line. v0.6.2: 39 findings,
  26 TP, 11 low impact, 2 unclear.
* Wider corpus (v0.7.0): 41 repositories (these 11, 7 more used earlier and
  23 new ones), all used for tuning: 159 findings, 85 TP, 74 low impact,
  0 FP; v0.6.2 gave 132 findings with 9 FP. On 11 held-out repositories
  the 0.7.0 pre-release build gave 41 findings with 5 FP (the released
  0.7.0 binary gives 36; see [How accurate is it?](#how-accurate-is-it)). Details and the per-rule table:
  [real-world check](docs/real-world-check.md#v070-detection-accuracy-2026-12-11).
* 0.6.2: 95% of findings were factually correct (37/39); 67% pointed at a
  genuinely abusable handler (stalled InvokeClient, spoofable table-as-Player,
  client-chosen inventory keys, unbounded spawning, client-placed deployables).
* v0.1.0 to v0.4.1 gave 35 findings with 6 FP/unclear, all RL005. v0.5.0
  recognises idempotent `FindFirstChild` creation, one-shot flags,
  per-player caps and admin gates (3 FPs gone), and now sees
  `Instance.new(...).Parent = x` and `x:Clone().Parent = x` (1 new finding,
  correct, low impact). Re-reviewing showed that one former "FP" is a true
  positive: the one-shot flag covers only part of the handler.
* 8 of the 11 repositories were used to tune heuristics; 3 were held out
  until v0.4.1. The 0.5.0 RL005 changes were checked against all 11, so
  there is no untouched holdout set any more. Recall was not measured.
* v0.5.1 tightens the RL005 guards (look-alikes found in review); the
  rescan gives identical findings on all 17 local corpora.
* v0.6.2 recounts: the 0.5.x table (33) left out three `wave` findings
  added in v0.2.0 and the place-file copy of a `ruinex` finding (all TP).
  RL005 now also counts `.Value` increments and `Health` changes that no
  client argument reaches (2 new findings in `Throw`, both paid upgrades:
  correct, low impact).

After the 0.2.0 changes (wrapped handlers, varargs) the same repositories were
rescanned: 10 of 11 give identical findings; `tommyscholly/wave` gains three
findings in `STAS3N.lua` (`heal` negated into `TakeDamage`, `thing` indexed
without a type check), all correct (Luau type annotations are not runtime checks).
The repositories contain no wrapped handlers, so that feature is covered by
golden vectors only.

v0.3.0 rescan: findings on the 11 repositories are unchanged; their Rojo
projects now move 39 client library files of `banana-arc` out of the scan and
add two server Scripts in `StarterCharacterScripts` (Evostrike). On six extra
public Knit repositories, 21 previously invisible Knit handlers are analysed
and give one finding (true positive: unchecked `newHeight` in a Knit client
method).

Place files (unreleased): the 17 local corpora give identical Luau results;
14 place/model files from six public repositories that commit them decode
without error and give one finding (correct, low impact) and one documented
miss; see the [real-world check](docs/real-world-check.md#place-and-model-files-unreleased-2026-12-10).

Networking libraries (unreleased): the 17 local corpora give identical
results; on four public repositories that use Blink, ByteNet, Comm and
BridgeNet2, 42 previously invisible library handlers are analysed (0 new
findings; one documented miss: a BridgeNet2 currency handler that forwards
its argument to another function); see the
[real-world check](docs/real-world-check.md#networking-libraries-unreleased-2026-12-11).

Tests: unit tests, CLI tests, a SARIF schema test and golden vectors in
[`tests/vectors/`](tests/vectors) (plain data files, reusable by ports).

## Limitations

* Syntactic, but position-aware within a handler (0.8.0): a check counts
  only where it dominates the use (before it, in a block that still holds,
  rejecting in the right direction; see [docs/confidence.md](docs/confidence.md)).
  Conditions that can never both hold (`x ~= x and x == math.huge`) and
  one-sided bounds are not reasoned about. Client values are followed through local
  copies, arithmetic, fields of client tables, loop variables, helper
  functions of the file and of `require`d modules inside the scanned tree (up to
  4 levels, cycle-safe), return values and methods of objects a lookup returned
  ([docs/following.md](docs/following.md)).
* Following stops at values stored in tables and read elsewhere, closures,
  `pcall(fn, value)` / `task.spawn(fn, value)`, functions held in variables, and
  modules outside the scan (assets, packages). A module name that matches more
  than one script is not followed. Damage or currency changed through custom helper
  APIs (`stats:updateProperty("health", ...)`) is a sink once it is listed under
  `sinks` in `remotelint.toml`; a registration wrapper under `listeners`.
* Varargs are only tracked through `local a, b = ...` and
  `local a, b = select(n, ...)` (literal `n`); `{...}` and `table.unpack` are not. Wrappers are not modelled: any wrapper
  is assumed to rate-limit, and a schema-like argument (table, call or
  schema-named value) is assumed to validate everything; a call next to a name
  counts, so `wrap(guard(fn, 1), cooldown)` is read as having a schema.
* Knit: client methods and `Client.<Signal>:Connect` listeners are analysed
  when the service is a name or field path (`self.Client`,
  `ShopService.Client`, `self.MatchService.Client`), not an instance path
  rooted at `workspace`, `game` or `script` or going through `.Parent`
  (`workspace.Client.Touched`); a local holding an instance
  (`local f = workspace.F; f.Client.Touched:Connect(...)`) in a file that uses
  Knit is still read as a Knit signal. An alias of the client table
  (`local C = S.Client; function C:Buy(player, id)`) is not followed;
  Knit middleware (`Middleware = { Inbound = ... }`) is not modelled, so
  validation done there is invisible.
* Networking libraries ([docs/libraries.md](docs/libraries.md)): BridgeNet2,
  Warp and Comm objects must be created in the scanned file; library
  middleware, Warp schemas and IDL/schema ranges are not read, so float
  fields of typed libraries are not checked for NaN (RL002) and `unknown`/`Any`
  fields are taken as typed. Packet handlers are recognised by a
  `Packet(...)` object, a table of only Packet objects, or a required module
  whose name contains `packet`. Red `X:Server():On(fn)` counts when `X` is a
  `Red.Event(...)` or any required module (what the module returns is not
  read). BridgeNet2 `:RateLimit` covers `:Connect`/`:Once`, not
  `OnServerInvoke`.
* Validator detection uses names (`isValid*`, `check*`, `t.*`, config list);
  a function named `checkSomething` that does not validate silences findings.
* `t` library calls are trusted as complete validation (including NaN).
* Place/model files: the classification uses the stored location only.
  Scripts that are moved or cloned at runtime, `require`s by asset id,
  `LinkedSource` and packages that are not stored in the file are not seen.
  A Studio plugin saved as a model has Legacy Scripts that remotelint treats
  as server code (`remotelint` cannot tell a plugin model from a game model).
* The client/server split comes from the Rojo project where one exists, else
  from folder names. Script `RunContext` set in `.meta.json` files or Studio is
  not read (it is read from place files). Every non-`.server` file in a client mount is skipped, including
  ModuleScripts that a server Script in the same Tool requires (a Tool mounted
  under `StarterPack`): handlers wired in such a module are not seen. Scan
  them with `--include-client` or `--no-project`.
* Files that full_moon cannot parse are reported and skipped (exit code 1
  unless `--allow-parse-errors`). One expression with more than 10,000
  operators is not analysed (stack safety). Comparison operands nested more
  than 32 operators deep are not inspected for checks (keeps long chains such
  as `a == b == c ...` linear).

## Assumptions

* The first handler parameter is the sending Player (true for `OnServerEvent`
  and `OnServerInvoke`), except for ByteNet listeners, which receive
  `(data, player)`.
* Instance-only members (`Parent`, `FindFirstChild`, `GetAttribute`,
  modifying methods, ...) are taken as evidence that a value is an Instance.
* Equality with a non-literal value is taken as an identity/ownership check.

## License

MIT, see [LICENSE](LICENSE). Contributions welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).
