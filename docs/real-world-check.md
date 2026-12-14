# Real-world check (2026-12-10, remotelint v0.1.0; updated for v0.7.0)

**Current numbers (v0.7.0, 11 original repositories): 46 findings, 27 TP
(59%), 19 correct but low impact, 0 false positives. On 41 repositories:
159 findings, 85 TP, 74 low impact, 0 false positives (v0.6.2: 132
findings, 9 false positives).** The tables in the first sections are the
v0.1.0 baseline; each later section lists what changed. The
[v0.7.0 section](#v070-detection-accuracy-2026-12-11) has the current
counts; the [v0.6.2 section](#v062-rl005-state-changes-without-a-client-argument-2026-12-11)
recounts the 0.6.2 findings.

Public open-source Roblox game repositories were shallow-cloned and scanned
with default settings (no config). Every finding was reviewed by hand in its
source context. Nothing from these repositories was executed.

## Repositories

| Repository | Commit | Files scanned | Handlers | Findings (v0.1.0) | Findings (v0.6.2) | Set |
|---|---|---|---|---|---|---|
| [Kampfkarren/zombie-strike](https://github.com/Kampfkarren/zombie-strike) | 9a3497e | 309 (191 client skipped) | 55 | 6 | 5 | tuning |
| [beters02/Evostrike](https://github.com/beters02/Evostrike) | 221a3a2 | 220 (100 client skipped) | 63 (+2 unresolved) | 10 | 10 | tuning |
| [l0exy1h/Operation-Scorpion](https://github.com/l0exy1h/Operation-Scorpion) | 1be1c9f | 187 (5 parse errors) | 21 | 5 | 5 | tuning |
| [jll123567/ruinexGameScripts](https://github.com/jll123567/ruinexGameScripts) | 933efc1 | 5 | 6 | 1 | 2 | tuning |
| [voximity/brick-building-game](https://github.com/voximity/brick-building-game) | a354fd5 | 9 | 2 | 1 | 1 | tuning |
| [tommyscholly/wave](https://github.com/tommyscholly/wave) | fbe573e | 240 | 15 (+1 unresolved) | 4 | 6 | tuning |
| [FajarFnyaFerrary/district](https://github.com/FajarFnyaFerrary/district) | c651f02 | 73 | 3 | 0 | 0 | tuning |
| [yan3321/roblox-code](https://github.com/yan3321/roblox-code) | 39c9652 | 8 | 2 | 0 | 0 | tuning |
| [icodewithmaplesyrup/Throw](https://github.com/icodewithmaplesyrup/Throw) | c6875c1 | 31 | 14 | 3 | 5 | holdout |
| [wallwpcab/Roblux_sample_game](https://github.com/wallwpcab/Roblux_sample_game) | 86bce91 | 4 | 2 | 3 | 3 | holdout |
| [u-train/banana-arc](https://github.com/u-train/banana-arc) | 6d5faf9 | 40 | 1 | 2 | 2 | holdout |
| **Total** | | **1126** | **184 (+3)** | **35** | **39** | |

"Tuning" repositories were used to fix false positives during development
(lowercase `:connect` support was added after the first scan; the first
full pass then gave 48 findings; fixes: self-damage no longer counts as costly
for RL005, lookups like `GetPlayerByUserId(id)` no longer count as sink flow
for RL004, `seen[player] = true` counts as a debounce). The "holdout" repositories were scanned once after the last rule
change and not used for tuning.

## Verdicts (v0.1.0)

* **TP**: the claim is correct and the handler is abusable (spoofed data,
  unbounded spawning, stalled server thread, ...).
* **Correct, low impact**: the claim is factually correct (for example the
  argument really is not type-checked) but the worst outcome is a handler
  error, or the remote is already admin/developer-gated.
* **FP / unclear**: the risk is mitigated by something remotelint cannot see
  (state guards, idempotent creation, quantity caps) or could not be confirmed.

| Rule | Findings | TP | Correct, low impact | FP / unclear |
|---|---|---|---|---|
| RL001 unvalidated-argument | 15 | 8 | 7 | 0 |
| RL002 number-not-finite | 1 | 0 | 1 | 0 |
| RL003 instance-without-ownership | 1 | 1 | 0 | 0 |
| RL004 client-value-to-sink | 1 | 1 | 0 | 0 |
| RL005 missing-rate-limit | 11 | 5 | 0 | 6 |
| RL006 server-invoke-client | 6 | 6 | 0 | 0 |
| **All** | **35** | **21 (60%)** | **8 (23%)** | **6 (17%)** |
| Holdout only | 8 | 4 | 3 | 1 |

Factually correct findings (TP + low impact): 29/35 = 83% overall, 7/8 on
the holdout set. Strict precision (TP only): 60% overall, 4/8 on the holdout.
All six FP/unclear findings are RL005 (the note-level rule; v0.5.0 removes three of them and re-rates one as TP, see the last section). Without RL005:
24 findings, 16 TP, 8 low impact, 0 FP.

Recall was not measured (there is no labelled ground truth); the rules are
deliberately conservative and miss, for example, validation in called
functions and fields of struct arguments (`data.amount` into a sink). Vararg
arguments (`...`) and handlers wrapped in other calls were missed by v0.1.0;
both are analysed since v0.2.0.

## Per-finding notes

| Finding | Verdict | Note |
|---|---|---|
| zombie-strike LobbyHandler:106 RL005 | unclear | CreateLobby, validated, no limit; impact not confirmed |
| zombie-strike LobbyHandler:250 RL005 | unclear | JoinLobby, Instance.new, impact not confirmed |
| zombie-strike SendFeedback:13 RL001 | low | `message:match` without type check; errors only |
| zombie-strike MobileBaby:3 RL005 | FP | creation is idempotent (`FindFirstChild` guard) |
| zombie-strike RuddevGunScript:249 RL001 | low | `position` arithmetic without typeof; errors only |
| zombie-strike RuddevGunScript:253 RL001 | TP | client-reported hit list not type-checked |
| Evostrike EvoPlayer:351 RL006 | TP | client can stall ForceKill so TakeDamage never runs |
| Evostrike States:294, :303 RL006 | TP | server branch invokes clients |
| Evostrike fc_remotes:7, :18 RL006 | TP | InvokeAllClients loop; one client stalls all |
| Evostrike GameService:389, 1v1:476, Deathmatch:103 RL001 | TP | client-chosen inventory key and item |
| Evostrike GameService:696 RL001 | TP | `"Get" .. action` lets the client call any Get* method |
| Evostrike ShopScript:51 RL001 | low | admin-gated |
| Operation-Scorpion MatchMaking:150, :263 RL001 | TP | `args[1]` used as a Player; a table can spoof `.Name` |
| Operation-Scorpion Invade:206, DSHandler:274 RL001 | low | values compared/looked up later; errors only |
| Operation-Scorpion Wait:59 RL005 | FP | one-shot `dataRetrieved` flag |
| ruinexGameScripts ruinexMgnt:4 RL005 | TP | every fire clones and enables a new script |
| brick-building-game Network:22 RL006 | TP | generic server-side invoke helper |
| wave STAS3N:41 RL005 | TP | unlimited heal requests (heal amount from varargs) |
| wave SkillHandler:80 RL005 | TP | unlimited self-heal while skill equipped |
| wave DeployableEngine:21 RL005 | FP | deployables are capped per player |
| wave DeployableEngine:54 RL004 | TP | deployable placed at any client-chosen CFrame |
| Throw MoneyHandler:26 RL002 | low | NaN passes `amount <= 0`; developer-gated |
| Throw Spawning System:653 RL005 | TP | any client can trigger spawn rolls (capped) |
| Throw Spawning System:660 RL005 | FP | developer-gated and capped |
| Roblux_sample_game TAS_Server:12 RL005 | TP | new ScreenGui per invoke |
| Roblux_sample_game TAS_Server:49 RL001 | low | arithmetic on unchecked number for display |
| Roblux_sample_game TAS_Server:64 RL001 | TP | client-supplied CFrames applied to the character |
| banana-arc init.server:19 RL001 | low | length bounded, type unchecked |
| banana-arc init.server:27 RL003 | TP | client can clone any visible part |

## Rescan with v0.2.0 (2026-12-10)

Wrapped-handler and varargs support. Ten repositories give identical findings;
`wave` gains three, all true positives:

| Finding | Verdict | Note |
|---|---|---|
| wave STAS3N:50 RL004 | TP | `heal` from varargs negated into `TakeDamage` (owner-gated handler) |
| wave STAS3N:50 RL001 | TP | `heal` negated without a type check (annotation is not a runtime check) |
| wave STAS3N:53 RL001 | TP | `thing` indexed without a type check |

Rescanned again with v0.2.1 (2026-12-10): findings on all 11 repositories are unchanged from v0.2.0.

## Rescan with v0.3.0 (2026-12-10)

New: Rojo project classification, Knit service handlers, `tonumber` aliases and
`select(n, ...)` varargs.

**The 11 original repositories.** Findings are unchanged (35 reviewed findings, plus the
three from v0.2.0). Four repositories have a `default.project.json` that is now used:

* `u-train/banana-arc`: the project mounts `src` as a Tool in `StarterPack`.
  39 Roact library modules under `src/Libraries` are now classified as client
  code and skipped (scanned files 40 to 1); `src/server/init.server.lua` is
  still scanned because `*.server.lua` files are never skipped. Same findings.
* `beters02/Evostrike`: two `*.server.lua` Scripts under `src/client/character`
  (mounted in `StarterCharacterScripts`; server Scripts that end up in the
  character model in Workspace can run on the server) are now scanned; one has an `OnServerEvent`
  handler that only forwards its arguments (no finding, by design).
* `FajarFnyaFerrary/district`, `tommyscholly/wave`: no change.

**Knit repositories (new, not used for tuning).** Six public repositories that use
[Knit](https://sleitnick.github.io/Knit/docs/services), shallow-cloned on
2026-12-10:

| Repository | Commit | Knit handlers v0.2.1 | v0.3.0 | Findings v0.3.0 |
|---|---|---|---|---|
| Sealflux/Roblox-Systems-Portfolio | 0094f8f | 0 | 12 | 1 |
| tue8/InventoryMakerKnit | 7bd663a | 0 | 7 | 0 |
| AlexeyPentegov/roblox-demo-pickaxe-roll | c5978d8 | 0 | 2 | 0 |
| ausidev/roblox-backend-datamanager | 6d88312 | 0 | 0 (only `:Fire`) | 0 |
| mrhooklaw/Knit-Base | bab63a9 | 0 | 0 | 0 |
| gostrafx/Roblox-starter | cd7cb75 | 0 | 0 | 0 |

| Finding | Verdict | Note |
|---|---|---|
| Sealflux FillService:89 RL001 | TP | `newHeight` from `FillService.Client:UpdateWaterLevel` goes into `math.min`/`math.max` and the stored water level without a type or NaN check |

21 Knit handlers that were invisible before are now analysed and give the one
finding above. The other 20 handlers were not reviewed by hand for misses;
recall was not measured.

## v0.4.0 rescan (robustness release)

The JSON reports of v0.4.0 and v0.3.2 are identical on the 13 corpora
available locally (7 of the original repos and the 6 Knit repos, scanned with
default options). Only the exit
code changes for l0exy1h/Operation-Scorpion: its 5 legacy files that full_moon
cannot parse now make the run exit 1 (use `--allow-parse-errors` or `exclude`
them). Warm wall time is about 10-25 % higher (one helper thread per file, and
a second lexing pass for files over 20 kB): zombie-strike 0.5 s -> 0.6 s,
Operation-Scorpion 3.3 s -> 3.7 s on the development machine.

## Place and model files (unreleased, 2026-12-10)

**Rescan of the 17 local corpora** (11 original + 6 Knit repositories,
default options, JSON compared with v0.4.1): findings and parse failures of
all `.lua(u)` files are identical. Place files appear in three of them:

* `jll123567/ruinexGameScripts` (no Rojo project): `ruinexPlace.rbxl` is now
  decoded; 34 more scripts are scanned and give one finding,
  `ruinexPlace.rbxl:ServerScriptService.ruinexMgnt:4:1 RL005`, the same
  handler as the already reviewed `ruinexMgnt.lua:4 RL005` (TP; the place
  file holds a copy of the scripts).
* `tommyscholly/wave` (18 files) and `tue8/InventoryMakerKnit` (1 file): the
  folders use a Rojo project, so the place/model files are counted as skipped
  and the results are unchanged.

**New: public repositories that commit place files** (found with GitHub code
search for `OnServerEvent` in `.rbxlx` files, shallow-cloned on 2026-12-10,
nothing executed). Each place/model file was also scanned on its own:

| Repository | Commit | Rojo | File | Scripts scanned / client skipped | Handlers | Findings |
|---|---|---|---|---|---|---|
| [YarikSuperpro/FPX](https://github.com/YarikSuperpro/FPX) | 52f73b2 | no | `FPX.rbxl`, `.rbxlx`, `.rbxm`, `.rbxmx` | 2 / 1 each | 0 | 0 |
| [dobachi/roblox-rpg](https://github.com/dobachi/roblox-rpg) | 96633c3 | yes | `place.rbxlx` | 36 / 13 | 6 | 1 |
| [FiaresAlan/FeedAGiant](https://github.com/FiaresAlan/FeedAGiant) | 374c954 | yes | `FeedAGiant.rbxl` | 17 / 12 | 16 | 0 |
| | | | `FeedAGiant.rbxlx` | 16 / 12 | 16 | 0 |
| | | | `tools/Rojo_plugin_v7.4.4.rbxm` | 79 / 0 | 0 | 0 |
| [LLCOOLTIGHT/TightHunter](https://github.com/LLCOOLTIGHT/TightHunter) | ad1db13 | yes | `TightHunter-Fixed.rbxlx` | 10 / 3 | 5 | 0 |
| | | | `TightHunter-Test.rbxlx` | 11 / 6 | 5 | 0 |
| [andyjphu/iron-islands](https://github.com/andyjphu/iron-islands) | 5413fd7 | yes | `iron-islands-lobby.rbxlx` | 5 / 2 | 3 | 0 |
| | | | `iron-islands-match.rbxlx` | 9 / 5 | 3 | 0 |
| [mduczzz/Train-To-God](https://github.com/mduczzz/Train-To-God) | 5e8e666 | yes | `TrainToGod.rbxlx`, `test.rbxlx` | 4 / 1 each | 9 | 0 |

| Finding | Verdict | Note |
|---|---|---|
| roblox-rpg `place.rbxlx:ServerStorage.ScenarioTests.Harness:66:16` RL006 | correct, low impact | `bridge:InvokeClient(player, ...)` in a scenario-test harness ModuleScript; the claim is right, but it is test tooling, not a game remote |

Observations:

* All 14 files decoded without error (largest 473 kB, 107-232 ms per file
  including process start on the development machine); the binary and XML
  saves of FPX give identical scripts (place: 3, model: 3). FPX is the only
  Studio-only repository and a real RunContext case: `ReplicatedStorage.ServerAuthority`
  is a Script with RunContext `Server` in ReplicatedStorage (scanned) and
  `ReplicatedStorage.LocalScript` is a Script with RunContext `Client`
  (skipped). Its one handler is a **miss**: it is wired through helper
  functions, `Connect(GetProperty(CameraRotation, "OnServerEvent"), function(plr, data) ... end)`,
  a shape the handler detection does not recognise (recall gap of the Luau
  analysis, not of the place-file reader).
* FeedAGiant's four animation models (`assets/anims/*.rbxmx`) contain no
  scripts and were not counted in the table.
* Directory scans of the five Rojo repositories skip their place/model files
  (14 files) and are unchanged. In `dobachi/roblox-rpg` the six handlers
  above are not in the cloned Luau sources: `default.project.json` maps
  `ServerStorage.ScenarioTests` (the flagged `Harness`) and other folders to
  `framework/...`, which is the git submodule
  [dobachi/rpg-framework](https://github.com/dobachi/rpg-framework)
  (`.gitmodules`) and was not cloned (shallow clone without
  `--recurse-submodules`). A directory scan of a checkout with the submodule
  would analyse them; without it, naming the place file finds them. The other repositories' place files repeat handlers
  that the directory scan already analyses.
* The Rojo plugin model (`Rojo_plugin_v7.4.4.rbxm`) is a Studio plugin, but
  its Legacy Scripts are scanned as server code (documented limitation; no
  handlers, no findings).
* One finding in 15 files is a small sample; precision and recall of the
  place-file path are those of the Luau analysis, which is unchanged.

## Place-file hardening rescan (unreleased, 2026-12-10)

After the fixes from an independent review of the place-file reader (path
length limits, ModuleScripts beside server Scripts in Starter services, XML
depth tokenizer, name escaping, SARIF fingerprints, decoder timeout), the 17
local corpora, the six place-file repositories above (same commits,
re-cloned) and each of their 38 place/model files on its own were scanned
with the previous build and the new one (default options, JSON compared):
findings, parse failures, stats and exit codes are identical. No corpus
script hits the new limits, and no ModuleScript changes its client/server
role.

## Networking libraries (unreleased, 2026-12-11)

**Rescan of the 17 local corpora** (11 original + 6 Knit repositories,
default options, JSON compared with the build before this change): findings,
handler counts and parse failures are identical. None of them uses one of
the newly supported libraries' server shapes.

**New: public repositories that use networking libraries** (found with
GitHub code search for each library's server call, shallow-cloned on
2026-12-11, nothing executed):

| Repository | Commit | Library | Handlers before | After | Findings before / after |
|---|---|---|---|---|---|
| [ItipatS/Voxl](https://github.com/ItipatS/Voxl) | de16550 | Blink | 2 | 15 | 0 / 0 |
| [OsamuDF/Football-Remake](https://github.com/OsamuDF/Football-Remake) | 10b1cb0 | ByteNet | 0 | 2 | 0 / 0 |
| [davidnurkkala/under-siege-rpg](https://github.com/davidnurkkala/under-siege-rpg) | 6b3181b | Comm (RbxUtil) | 0 | 25 | 0 / 0 |
| [snaker938/drakons-legacy](https://github.com/snaker938/drakons-legacy) | 80adbd3 | BridgeNet2 | 10 | 12 | 2 / 2 |

42 library handlers that were invisible before are now analysed. Notes:

* Voxl: the 13 Blink listeners are all server listeners
  (`require(ServerScriptService.ServerNet)`, the IDL's `ServerOutput`); the
  client listeners of the same IDL are in client folders and skipped. Spot
  check: `UseSlot` compares `slot` with bounds, which NaN would pass, but the
  IDL declares `Data: u8`, so no NaN can arrive; not reporting RL002 for
  typed arguments is right here.
* under-siege-rpg: Comm signals are created and connected in one chain
  (`self.Comm:CreateSignal("CardPlayed"):Connect(...)`); every handler checks
  its arguments with `t` before use. No finding is expected.
* Football-Remake: two server ByteNet listeners with `(data, player)`; the
  client `PingController` listener is in a client folder. Fields of `data`
  are passed to other functions (not analysed).
* drakons-legacy: the `bridge.OnServerInvoke = ...` handlers were
  already analysed as plain `OnServerInvoke`; the two RL001 findings are
  unchanged and now name BridgeNet2. Two `bridge:Connect` handlers are new.
  **Miss:** `addDraken.OnServerInvoke = function(localPlayer, amountToAdd)`
  forwards a client-chosen amount to `Module.AddDraken` (currency), which
  remotelint does not follow (validation and sinks in called functions are
  invisible by design).

**After the library review fixes** (BridgeNet2 `OnServerInvoke` no longer
counts as rate-limited, `DisableRateLimit`, chained BridgeNet2/Warp
constructors, Blink/Zap server-module test by path segment, Red receiver
binding, Packet tables, 2026-12-11): the 17 local corpora and the four
repositories above (same commits, re-cloned) were scanned with the previous
build and the new one (default options, JSON compared): identical findings
and handler counts (Voxl 15, Football-Remake 2, under-siege-rpg 25,
drakons-legacy 12 handlers; 2 findings in total). None of them uses
`:RateLimit`, a chained BridgeNet2/Warp constructor, Red, or a mixed Packet
table, and Voxl's server module path (`ServerNet`) still counts.

## v0.5.0: RL005 guards and assignment-target calls (2026-12-11)

Two analysis changes, both in RL005 (see [RL005](rules/RL005.md)):

* Bounded work is no longer reported: idempotent creation
  (`if not x:FindFirstChild("Name") then Instance.new ... end`), a one-shot
  flag that the handler never resets, a per-player cap (the count derived
  from the sender, the limit named `max`/`limit`/`capacity`) and an
  admin/developer gate. Each guard only covers the code inside its `if`
  (or after its top-level early-exit form).
* Costly calls inside an assignment target are now seen:
  `Instance.new("Part").Parent = workspace`, `tool:Clone().Parent = backpack`.
  Before, these were invisible (a recall gap; the RL005 doc's own
  "Reported" example was not reported).

**Rescan** (default options, JSON compared with the v0.4.1-based build before
the change): the 17 local corpora (11 original + 6 Knit) and the four
networking-library repositories (same commits as above). The six
place-file repositories were not available locally and were not rescanned.
Handler counts, parse failures and exit codes are unchanged everywhere;
findings change in three repositories:

| Finding | Before | v0.5.0 | Verdict |
|---|---|---|---|
| zombie-strike MobileBaby:3 RL005 | reported (FP) | gone | idempotent `FindFirstChild` creation |
| wave DeployableEngine:21 RL005 | reported (FP) | gone | per-player cap `deployableQuantity < maxQuantity`, both from `player:GetAttribute`; `deployableName` is looked up in `WeaponStats` |
| Throw Spawning System:660 RL005 | reported (FP) | gone | `if not isDeveloper(player) then return end` |
| Throw CheckMoney:11 RL005 | not seen | new | correct, low impact: `tool:Clone().Parent = player.Backpack` runs only after the price is paid, so the money bounds it (the handler also calls `ServerStorage:WaitForChild(itemName)` with the client's name before validating it, which can leave a thread waiting forever per call) |

**Re-review:** Operation-Scorpion `Wait:59` RL005 was rated FP ("one-shot
`dataRetrieved` flag"). The flag only guards the `initData` block; after it,
every call runs `sql.query` (the game's database module), `script.Stats:Clone()`,
`Instance.new` and `GetUserThumbnailAsync`. The finding is correct and is now
rated TP. remotelint keeps reporting it because the costly calls are outside
the guarded block.

Totals for the 11 original repositories:

| Rule | Findings | TP | Correct, low impact | FP / unclear |
|---|---|---|---|---|
| RL001-RL004, RL006 | 24 | 16 | 8 | 0 |
| RL005 missing-rate-limit | 9 | 6 | 1 | 2 |
| **All** | **33** | **22 (67%)** | **9 (27%)** | **2 (6%)** |

Factually correct: 31/33 = 94% (was 29/35 = 83%). Strict precision: 22/33 =
67% (was 60%). The two remaining unclear findings are zombie-strike
`LobbyHandler:106` and `:250` (state guards such as `getPlayerLobby(player)`
that remotelint cannot read). The former holdout repositories (Throw,
Roblux_sample_game, banana-arc) now give 8 findings: 4 TP, 4 low impact, 0
FP; they were looked at while designing the guards, so they are no longer a
clean holdout set.

## v0.5.1: stricter RL005 guards (2026-12-11)

A review found look-alikes that the 0.5.0 guards hid (all reported by
0.4.1): `if isAdmin(player) then return end` (inverted gate),
`FindFirstChild` guards for a name that is never created, caps whose count
never changes or whose "limit" is `hum.MaxHealth` or `math.max(..)`, and
one-shot flags reset by another remote or set after a yielding call. 0.5.1
requires each guard to bound the work (see [RL005](rules/RL005.md)); the
look-alikes are in `tests/vectors/rl005_guards.luau`.

**Rescan** (default options, JSON compared with the 0.5.0 build): the 17
local corpora (11 original + 6 Knit), 212 handlers, 38 findings. Findings,
handler counts and stats are identical. The three FPs removed in 0.5.0 stay
removed: zombie-strike `MobileBaby` names and parents the `MobileDamageBuff`
it looks for, wave `DeployableEngine` writes the count back with
`SetAttribute("NumDeployable"..deployableName, deployableQuantity + 1)`,
and Throw uses `if not isDeveloper(player) then return end`. The
networking-library and place-file repositories were not available locally
and were not rescanned; none of the changed guards is library-specific.

## v0.6.0: desktop app, no analysis change (2026-12-11)

0.6.0 adds the desktop app and a progress/cancel entry point to the scan
loop (files are now collected for all roots before linting, in the same
order). **Rescan** (default options, `--format json`, compared with the
0.5.1 build of `main`): all 34 local data folders, including the 17 Roblox
corpora (212 handlers, 38 findings). The JSON is identical apart from the
`version` field.

## v0.6.1: desktop app fixes, no analysis change (2026-12-11)

0.6.1 only changes the desktop app and adds `rojo::with_display_dir`, which
the CLI does not call (without it, Rojo project paths are still shown
relative to the current directory). The rule logic and the CLI's report are
unchanged, so the corpora were not rescanned; the golden vectors and the
CLI tests pass unchanged.

## v0.6.2: RL005 state changes without a client argument (2026-12-11)

A review found that RL005 counted `Health` changes and `.Value` increments
only when a client argument reached the right-hand side, so
`player.leaderstats.Coins.Value += 1000` in an unlimited handler (free
currency) gave no finding at all. 0.6.2 counts them as documented in
[RL005](rules/RL005.md) (lowering the sender's own health excepted).

**Rescan** (default options, `cd <corpus> && remotelint . --format json`,
compared with the 0.6.1 build): the 17 local corpora (11 original + 6
Knit). Handler counts, parse failures and all other findings are identical;
16 corpora give identical JSON apart from `version`. `icodewithmaplesyrup/Throw`
gains two findings, and `CheckMoney:11` RL005 now names the first unlimited
work as "value change" instead of the clone:

| Finding | Verdict | Note |
|---|---|---|
| Throw CarryUpgrade:38 RL005 | correct, low impact | `moneyRaw.Value = moneyRaw.Value - upgradeCost` and the capacity attribute; paid and capped at 10, so the money bounds it |
| Throw Rebirth:29 RL005 | correct, low impact | `rebirths.Value = rebirths.Value + 1` after a price check; the money resets to 0, so it is bounded |

The networking-library and place-file repositories were not available
locally and were not rescanned.

**Recount** for the 11 original repositories. The v0.5.0 table (33) was
derived from the v0.1.0 baseline and missed the three `wave STAS3N`
findings added in v0.2.0 (all TP) and the `ruinex` place-file copy of
`ruinexMgnt:4` RL005 (TP, scanned since place files are read). With those
and the two new findings:

| Rule | Findings | TP | Correct, low impact | FP / unclear |
|---|---|---|---|---|
| RL001-RL004, RL006 | 27 | 19 | 8 | 0 |
| RL005 missing-rate-limit | 12 | 7 | 3 | 2 |
| **All** | **39** | **26 (67%)** | **11 (28%)** | **2 (5%)** |

Factually correct: 37/39 = 95%. Strict precision: 26/39 = 67%. Per
repository: zombie-strike 5, Evostrike 10, Operation-Scorpion 5, ruinex 2,
brick 1, wave 6, district 0, roblox-code 0, Throw 5, Roblux 3, banana-arc 2.
With the 6 Knit repositories: 40 findings on 17 corpora (0.6.1: 38).

## v0.7.0: detection accuracy (2026-12-11)

**Corpus.** 41 public repositories, shallow clones at their HEAD of
2026-12-11: the 11 original ones above, 7 more from the earlier Knit and
networking-library checks and 23 new public game
repositories found through GitHub code search (`OnServerEvent`,
`OnServerInvoke`, Knit, BridgeNet2, ByteNet, Warp, Red). 11 further new
repositories were set aside as a held-out set before any change and have not
been scanned with 0.7.0 by the person tuning the rules. Run as
`cd <corpus> && remotelint --format json --fail-on never .` (default
options). Every 0.6.2 finding was labelled TP (really abusable), LOW
(correct, low impact) or FP; every finding that is new in 0.7.0 was read and
labelled the same way. One reviewer did all labelling.

| Rule | 0.6.2 findings (TP/LOW/FP) | 0.7.0 findings (TP/LOW/FP) | FP removed | TP removed | New TP | New LOW |
|---|---|---|---|---|---|---|
| RL001 | 70 (28/40/2) | 93 (36/57/0) | 2 | 2 (folded into RL004) | 10 | 19 |
| RL002 | 5 (0/4/1) | 4 (0/4/0) | 1 | 0 | 0 | 0 |
| RL003 | 3 (3/0/0) | 7 (7/0/0) | 0 | 1 (moved) | 5 | 0 |
| RL004 | 14 (12/1/1) | 15 (14/1/0) | 1 | 1 (duplicate) | 3 | 0 |
| RL005 | 33 (19/9/5) | 33 (22/11/0) | 5 | 0 | 3 | 2 |
| RL006 | 7 (6/1/0) | 7 (6/1/0) | 0 | 0 | 0 | 0 |
| **All** | **132 (68/55/9)** | **159 (85/74/0)** | **9** | **4** | **21** | **21** |

The four removed TP reports are not lost bugs: two RL001 reports
(`wave STAS3N:50`, `Roblux TAS_Server:64`) are folded into an RL004 for the
same argument on the same line (one of them is new in 0.7.0), the RL003 in
`blox-dutty Lobby2` moved from the `:Destroy()` line to the `:TakeDamage()`
line with a hit-check message, and a second RL004 for the same client
position written to another part of the same effect is merged into the
first (one report per argument and movement property).

False positives removed: RL005 state flags (`Collected.Value`, an
`ActiveRange` attribute, `epicFails.CreateLobby`, "already in a lobby"; 5),
RL001 in a vendored `Knit-main/test` script (2), RL004 on a `.Unit`
direction times a fixed distance (1), RL002 on a number used only as a
table key (1).

New true positives, for example: a function-form `OnServerInvoke` that
clones any gun model per call (`blox-dutty EventHandler:9`), a free-model
gun kit that lets the client set any property of any Instance
(`Joint[Prop] = ...`) or destroy any value object, `not typeof(x) == "T"`
guards that never reject anything (6 in `JDMEDIA-Blade-Ball`, labelled low
impact), an equality on one element that hid an unchecked client table
(`call-to-arms WeaponService:57`), damage to any humanoid at any distance
behind a self-exclusion check (`Last-Ember DamageServer:31`), and a
negative amount that adds bows (`UltimateArrowSimulator Bows:48`, an upper
bound only).

**Missed bugs.** About 80 handlers that 0.6.2 left silent were read in the
23 new repositories; about 12 had a real problem. 0.7.0 reports 4 of them
(the function-form handler, the two broken guards, the one-element
equality). Still missed: damage and currency changed through custom helper
APIs (4), client choices stored without an unlock or ownership check (3),
logic bugs inside delegated Knit server functions (2). Relays to all
clients have no rule (2, low impact). This is a rough sample, not a
measured recall.

**Notes.** 7 RL001 reports are notes because the value never leaves the
handler. The plan expected more of the 40 "errors only" RL001 reports of
0.6.2 to become notes; none did, because their values are passed to other
functions, stored or used as keys, which the rule treats as leaving the
handler.

**Benchmark.** Every pattern above has a minimal reproduction in
`tests/bench/*.luau` (`cargo test --test bench`).

## Held-out check of 0.7.0 and fixes (2026-12-11)

**Method.** The 11 held-out repositories (ArmouredTycoon, blockgamev2,
Chess2021, Crazy-Float-2, hex-game, liarstable, Pioneers,
roblox-farming-game, Samurai-Rampage, Super-Nostalgia-Zone, Traitor; 331
handlers) were split off before any 0.7.0 change: new repositories sorted
case-insensitively by folder name, every third one held out. A reviewer who
did not write the detection changes built 0.7.0 from a fresh clone, ran
`remotelint --format json --fail-on never .` in each repository (and 0.6.2
for comparison) and read every finding in the source. Labels as above
(TP / LOW / FP; no finding was left unclear).

| Build | Findings | TP | LOW | FP | Factually correct (TP+LOW) | Strict (TP) |
|---|---|---|---|---|---|---|
| 0.7.0 | 41 | 15 | 21 | 5 | 87.8% | 36.6% |
| 0.6.2 | 36 | 14 | 17 | 5 | 86.1% | 38.9% |
| 0.7.0 without Pioneers | 22 | 4 | 13 | 5 | 77% | 18% |
| 0.6.2 without Pioneers | 17 | 3 | 9 | 5 | 71% | 18% |

Pioneers gives 11 of the 15 TP (near-identical RL005 notes on handlers that
call `HttpService:PostAsync` without a limit; one client can use up the
server's HTTP budget). On unseen code 0.7.0 is about as precise as 0.6.2;
the "0 FP" of the tuning set does not carry over.

**The 5 false positives:** an RL001 where a server-made `local key =
HttpService:GenerateGUID()` was taken for the client vararg `local key =
...` of a sibling branch; an RL002 on `x % 1 ~= 0`, which rejects NaN and
infinity; three RL005 notes on work bounded by state (accessories consumed
by the first call, `LoadCharacter` behind `if not player.Character`, an
ammo drop that sets the ammo to 0).

**Missed serious bugs** (both builds): a client price used as a fallback for
unknown items and spent through a custom currency helper (infinite money);
moves sent to an object returned by a lookup (`GetRound(id):MakeMove(...)`)
with no turn, membership or legality check; writes to an entity picked by a
client id; a client radius as the bound of a nested loop in another module
(server hang); unlimited `:Clone()` into workspace whose only debounce is in
a sibling branch.

**Fixes after the check.** Each pattern was fixed in general form with a
self-written reproduction (`tests/bench/rl_generalization.luau`, plus the
reviewer's own tricky cases): vararg locals are scoped to their block;
`x % 1 ~= 0` is a finite check; RL005 needs a written timestamp for a time
call to count, does not let evidence in one branch cover a sibling branch,
and accepts consumed loop items, "no character yet" and a spent stock as
bounds; RL004 reports a client number as a `for` bound without an upper
limit. Rescan with the fixed build:

* Held-out repositories: 36 findings, the 5 FPs are gone, no finding added
  or lost otherwise. The fixes were made after seeing these FPs, so this is
  not an independent measurement any more; the 0.7.0 numbers above are the
  honest estimate for unseen code. The missed bugs above are still missed.
* Tuning repositories (41): 156 findings; 3 low-impact RL005 notes on
  purchases bounded by the money they spend (`Throw` CarryUpgrade,
  CheckMoney, Rebirth) are gone, nothing else changed.

## 0.8.0 line: independent labels of the tuning corpus

The 104 tuning repositories gave 1544 findings with the 0.8.0 line before this
round (RL001 441, RL002 3, RL003 23, RL004 62, RL005 189, RL006 826). To
measure instead of guess, 129 of those findings and 40 handlers without a
finding were labelled by independent reviewers who read the source.

**Sampling.** Stratified, not random: per-rule quotas (RL001 36, RL002 3,
RL003 23, RL004 36, RL005 30, RL006 14), at least 3 items from every shape
cluster with 15+ findings, at most 12 per repository, spread over repositories
and clusters. Unflagged handlers: server files only (client, test and package
folders excluded) whose body contains state-changing words, at most 2 per
repository. Large near-identical clusters (795 RL006 findings in one repository
of tool scripts) are under-represented in the raw sample counts, so the
tables also give a stratum-weighted estimate. Some `.rbxl` line numbers in the
labels are best guesses.

**Labels before the fixes (0.8.0 line before this round).**

| Confidence | Sampled | TP | Low impact | FP | TP + low impact | Abusable (TP) |
|---|---|---|---|---|---|---|
| high | 54 | 18 | 29 | 7 | 87% | 33% |
| medium | 54 | 16 | 29 | 9 | 83% | 30% |
| low | 21 | 2 | 14 | 5 | 76% | 10% |
| all | 129 | 36 | 72 | 21 | 84% | 28% |

By rule (sampled; TP + low impact / TP): RL001 high 100% / 44% (18), RL001
medium 78% / 0% (9), RL002 high 100% / 0% (3), RL003 high 58% / 25% (12),
RL004 high 100% / 86% (7), RL004 medium 89% / 58% (19), RL005 medium 90% / 19%
(21), RL006 high 86% / 7% (14). Weighted to the stratum sizes, the high
confidence group (1099 findings, 826 of them RL006) was about 17% abusable,
72% low impact and 11% FP; without RL006 (273 findings) 47%, 50% and 2%.

Handlers without a finding: 6 of 40 hid a real problem (miss rate 15%, 95%
interval 7-29%): two remotes of one train kit with no sender check at all, a
debounce set only after yielding calls, a reload without an in-flight guard, a
reward remote that never marks the coin collected, and a map-generation remote
that can be re-fired forever.

**Clusters and what was done** (each fix has a self-written reproduction in
`src/analyze.rs` tests; none copies code from the repositories):

| Cluster | Items | Rule | Fix |
|---|---|---|---|
| `InvokeClient` in spec files, library wrappers, spawned threads, `pcall` | 13 of 14 RL006 | RL006 | graded by what a silent client stalls: loop high, plain call medium, spawned thread / Promise / event callback / `pcall` / returned wrapper low; spec, test and benchmark folders capped at low |
| argument overwritten by a server value (`local car = workspace:FindFirstChild(player.Name .. "Car")`) | 2 FP | RL003 | the name is a server value from that line to the end of its block |
| `if v:IsDescendantOf(plot) then ... return true end` read as a reject guard | 2 FP | RL003 | an exiting `if` whose condition only establishes a check when true guards its own block |
| distance kept in a local of a local (`offset = a - b; d = offset.Magnitude; if d < 20 then helper(h)`) not credited to the helper's damage | 2 FP | RL003 | the comparison credits the roots of the distance local |
| generic dispatcher after `typeof(first) == "number" and ... then ... return end` | 2 FP | RL001 | same accepting-branch fix |
| debug remote that does nothing unless `IsStudio()` | 1 FP | RL005 | a handler whose whole body is one `IsStudio()` branch is not live |
| `#text` of an unchecked argument (Cmdr) | 3 low impact | RL001 | low |
| only one fixed player passes (`if player ~= Owner then return end`, tool scripts) | 63 findings in one repository | RL001, RL002 | low |
| benchmark, test and example folders | 8 low impact | all | capped at low and labelled |
| NaN check missing, effect only on the sender's own data | 3 low impact | RL002 | never above medium |
| `target.Parent == script.Parent` (fixed container, no ownership) | 3 low impact | RL003 | medium |
| handler without a player argument that changes shared state | 2 MISS | RL003 | new note (low) |
| debounce set after yielding calls, in-flight guard missing, repeatable reward, endless re-fire | 4 MISS | RL005 | not fixed: needs reasoning about state over time |
| ownership of a whole machine through the sender's own tycoon, per-item lookups that prove ownership, `ValidationTests` tables with a rate check, idempotent cached rig, sender-keyed own entries | 6 FP | RL003, RL004, RL005 | not fixed |

**After the fixes (same items, so in-sample, and the fixes were written after
seeing these labels).** All 36 sampled TP are still reported at the same
confidence. Of the 54 sampled high findings, 24 stay high (18 TP, 6 low impact,
0 FP, so 75% abusable; about 62% when weighted to stratum sizes). The other 30
(7 FP and 23 low impact) are gone (4 FP) or moved to medium (1 FP, 7 low
impact) or low (2 FP, 16 low impact). Of the 40 unflagged handlers, 2 of the 6
MISS are now reported (as notes), and the 34 OK handlers got no new finding.
The whole high group on the 104 repositories went from 1099 to 197 findings
(186 without RL006); 24 sampled items are a small base for the after-rates.

Finding counts on the 104 tuning repositories, before and after:

| Rule | high | medium | low | total |
|---|---|---|---|---|
| RL001 | 226 -> 154 | 18 -> 12 | 197 -> 274 | 441 -> 440 |
| RL002 | 3 -> 0 | 0 -> 2 | 0 -> 1 | 3 -> 3 |
| RL003 | 15 -> 3 | 5 -> 11 | 3 -> 13 | 23 -> 27 |
| RL004 | 29 -> 29 | 33 -> 33 | 0 -> 0 | 62 -> 62 |
| RL005 | 0 -> 0 | 152 -> 148 | 37 -> 40 | 189 -> 188 |
| RL006 | 826 -> 11 | 0 -> 51 | 0 -> 764 | 826 -> 826 |
| all | 1099 -> 197 | 208 -> 257 | 237 -> 1092 | 1544 -> 1546 |

Synthetic harness (85 templates, 3566 files): recall 96.4% and 0 reports on
silent variants before and after; nothing got worse. On the 26 unseen
repositories of the next section a plain count (no labelling, no change made
from it) went from 61 to 59 findings, none added.

## 0.8.0 line: independent check on 26 unseen repositories

The detection engine changes of the 0.8.0 line (checks must dominate the use
they protect, confidence levels, limiter and wrapper discovery) were
developed against the synthetic benchmark and 104 tuning repositories. They
were then run once, without any further change, on 26 other public Roblox
repositories that were never used for tuning (a snapshot of each default
branch at scan time).

* Findings: 53 with 0.7.0, 59 with the 0.8.0 line (7 added, 1 replaced by a
  finding of another rule on the same line). Only the difference was
  reviewed; the 52 findings both builds report were not re-labelled.
* The 7 added findings, read in the source: 1 false positive (an argument
  checked through a checker object's `:assert(target)` method, not
  recognised as a type check), 2 abusable (an unthrottled HTTP call with
  client-built URL parts, and a client table key written before any check),
  4 low impact (respawn spam, a comparison that only throws, an unthrottled
  relay, an arithmetic use before the type check).
* No finding that 0.7.0 reported was dropped without a replacement.

This is a small sample; it shows no large regression, not an accuracy figure.

### Final independent test (2026-12-14)

A separate tester, who had not written any of the 0.8 changes, built the
branch from a fresh clone and scanned the same 26 repositories with both the
released 0.7.0 binary and the 0.8.0 line, then labelled every finding of the
0.8.0 build from the source.

| Subset | Findings | TP | Low impact | FP |
|---|---:|---:|---:|---:|
| 0.8.0, all 26 | 59 | 7 | 50 | 2 |
| 0.8.0, 23 repositories not vendored in the tuning corpus | 52 | 7 | 43 | 2 |
| 0.8.0, warning or error | 26 | 4 | 20 | 2 |
| 0.8.0, confidence high | 19 | 3 | 15 | 1 |
| 0.7.0, all 26 | 53 | 7 | 44 | 2 |

By rule (0.8.0): RL001 25 findings (0 TP, 2 FP), RL003 6 (3 TP), RL004 4
(1 TP), RL005 18 (3 TP), RL006 6 (0 TP). No finding was at `error` level.
The two false positives: an argument checked through a checker object's
`:assert(x)` method, and a table write dominated by a membership loop over a
server list. Both are general patterns and are open work, not fixed here.

Not independent in part: three of the repositories are vendored inside one
tuning repository, and three labelled items from those copies went into the
precision pass. Nine real bugs were found by reading unflagged handlers and
are not reported (decoded client values, a kick without `return`, handlers
registered through a string-dispatch wrapper, a client-chosen method name,
any Instance counted as a key, a missing distance check behind a wrapper, a
client-chosen part used in another module, an unchecked tool name, a
shutdown call).

### Calibration after the test (2026-12-14)

The 26 repositories of the test are tuning data from here on. All labelled
findings were used to calibrate confidence: the 129 sampled findings of the
tuning corpus (`labels_1..4`) and the 59 findings of the test, 188 in total
(177 still reported by the new build; the 11 that are gone are false
positives that earlier passes removed, the two checker-object and membership
loop false positives of the test among them). Findings are matched by
repository, file, rule and the nearest line.

| Confidence | Before: n / TP / low / FP | After: n / TP / low / FP |
|---|---|---|
| high | 43 / 21 / 21 / 1 (49% abusable) | 25 / 20 / 5 / 0 (80%) |
| medium | 67 / 20 / 40 / 7 | 65 / 20 / 39 / 6 |
| low | 69 / 2 / 61 / 6 | 87 / 3 / 78 / 6 |

By rule, the high group after: RL001 13 (8 TP), RL003 6 (6 TP), RL004 6 (6 TP).
Before, the high group held 11 low-impact RL001 (9 library dispatchers and
owner-gated handlers), 5 RL006 in helpers nothing calls, 3 low-impact RL003
(owner gated) and 2 low-impact RL004. The one abusable finding that left the
high group is an RL006 in a library method that loops `InvokeClient` and is
never called in that repository (now low). No abusable finding left the
reported set.

Honest reading: the rules (owner and allow lists, RL006 reachability,
RL001 consequence) were written while reading these findings, so 80% is an
in-sample number. It did not carry over: on 28 unseen repositories the high
group was 21% abusable (see the next section). On the 26 test repositories alone the high group is 4
findings, 3 abusable, which is not a measurement either. Measuring
the calibration needs a set of repositories nobody has looked at.

## 0.8.0 line: second independent test on 28 unseen repositories

Date 2026-12-14, build: branch `quality-0.8` at `ec61d0d` (the build before the
fixes below), against the released 0.7.0 binary (checksum compared with the
release asset).

**Method.** A tester who did not write any of the 0.8 changes took a list of
29 public Roblox repositories that nobody had looked at (not used for tuning
or for the first test). One had no URL and commit in the list and was skipped,
so 28 were scanned: read-only clones, every HEAD equal to the listed commit.
Both builds scanned each repository; every finding of 0.8.0 and the two that
only 0.7.0 reports were labelled from the source: TP (really abusable, or a
real missing guard that affects others or the economy), LOW (the claim is
true, the effect is small: usually "a wrong type only makes the handler
throw", the sender's own data, dev-only or unused code), FP (the claim is
wrong: the guard it says is missing exists), UNCLEAR. The tester also read
about 105 handlers, flagged or not, to look for bugs that are not reported,
and wrote 10 tricky handlers (6 exploitable, 4 safe look-alikes). Build,
`cargo fmt`, `clippy -D warnings`, all workspace tests, the synthetic harness
(96.4% recall, 0 silent variants reported) and the CI of the pull request
were all fine.

**Totals.**

| Build | Findings | TP | LOW | FP | Unclear | Correct (TP+LOW) | Abusable (TP) |
|---|---:|---:|---:|---:|---:|---:|---:|
| 0.8.0 | 97 | 8 | 61 | 27 | 1 | 71.1% | 8.2% |
| 0.7.0 | 66 | 6 | 44 | 16 | 0 | 75.8% | 9.1% |
| 0.8.0 without place-file/`Unused/` twins | 82 | 8 | 46 | 27 | 1 | 65.9% | 9.8% |
| 0.7.0 without twins | 57 | 6 | 35 | 16 | 0 | 71.9% | 10.5% |

Twins are findings reported twice because a repository ships `src/` and a
saved place file of the same scripts (15 findings, all LOW).

**0.8.0 by confidence.**

| Confidence | Findings | TP | LOW | FP | Unclear | Correct | Abusable |
|---|---:|---:|---:|---:|---:|---:|---:|
| high | 14 | 3 | 8 | 3 | 0 | 78.6% | 21.4% |
| medium | 61 | 4 | 34 | 22 | 1 | 62.3% | 6.6% |
| low | 22 | 1 | 19 | 2 | 0 | 90.9% | 4.5% |

By level: error 0; warning 56 (4 TP, 26 LOW, 25 FP, 1 unclear); note 41 (4 TP,
35 LOW, 2 FP). The 3 false positives at high are two `table.find` membership
checks and a domain parser; 8 of the high findings are "throws on a wrong
type".

**By rule, 0.8.0 (0.7.0 in brackets)**, findings / TP / LOW / FP:

| Rule | 0.8.0 | 0.7.0 |
|---|---|---|
| RL001 | 33 / 1 / 25 / 7 | 23 / 0 / 21 / 2 |
| RL002 | 16 / 1 / 1 / 14 | 15 / 1 / 1 / 13 |
| RL003 | 12 / 1 / 7 / 3 (+1 unclear) | 6 / 1 / 4 / 1 |
| RL004 | 5 / 1 / 1 / 3 | 1 / 1 / 0 / 0 |
| RL005 | 29 / 4 / 25 / 0 | 19 / 3 / 16 / 0 |
| RL006 | 2 / 0 / 2 / 0 | 2 / 0 / 2 / 0 |

**Old against new.** 64 findings are the same in both builds. Only 0.8.0 reports
33: 2 TP (an NPC-talk quest key written into the profile, garden-visit coin
farming), 17 LOW, 13 FP and 1 unclear (a horse hijack reported with a wrong
sink). Only 0.7.0 reports 2, both FP (a `finite(from)` validator), fixed in
0.8.0. Net: +2 abusable, +17 low impact, +11 false positives. The gain is small
and precision went down; **0.8.0 is not better than 0.7.0 on unseen games.**

**Causes of the 27 false positives.**

| Cause | FP | Rule | New in 0.8.0 |
|---|---:|---|---:|
| integer idiom `x ~= math.floor(x)`, `x == math.floor(x)`, `x % k ~= 0` rejects NaN, not recognised | 12 | RL002 | 0 |
| `x % 1 ~= 0` reported although documented as accepted (earlier in the same condition than the check) | 1 | RL002 | 1 |
| server lookup or membership: `table.find(list, x)`, `not PARTS[x]`, `invites[x]` | 5 | RL001-RL004 | 4 |
| a checker called in a loop over a literal table | 3 | RL001 | 3 |
| short-circuit and if-expression type checks, `math.clamp` bound, a domain parser | 4 | RL001, RL004 | 4 |
| RL003 ownership on a verified, consenting Player; on a shared, distance-checked world object | 2 | RL003 | 1 |

**Misses** (real bugs found by reading, not reported or only as an unrelated
remark; a lower bound, because at least 5 state-changing handlers were read in
only 9 repositories and 1 to 4 in the other 19):

1. `math.floor(tonumber(x) or 0)` then `<= 0` lets NaN through; the money and
   counters become NaN and every later `money < price` check is false:
   unlimited purchases (not reported).
2. Any task id completes a task with no proximity or id check, so a client
   wins the round remotely (only a type-order remark).
3. A hide request teleports into any hide spot with no distance check (only
   RL001).
4. A mining remote has no cooldown (instant mining; only an RL003 false
   positive).
5. The client picks any rod tier for free (only RL005 low and an RL002 FP).
6. Mounting any horse hijacks other players' horses (RL003 with a wrong sink).
7. A function returns any user's full save (information disclosure; only
   RL001 and RL005).
8. 56 handlers registered as `Net.onServerInvoke("Name", fn)` /
   `Net.onServerEvent("Name", fn)` in one repository were not analysed, and
   no hint said so (no concrete bug confirmed in the 3 read).

**Tricky handlers.** 0.8.0 flags 6 of 6 exploits and 0 of 4 safe look-alikes;
0.7.0 flags 3 of 6 and 1 safe one.

**Caveats.** 8 abusable findings: the percentages have wide margins. One
tester labelled everything. The false positives are clustered (12 come from one
idiom). 12 of 28 repositories had no finding in either build. The miss list is
a lower bound. Repositories are a snapshot at the listed commit.

### Fixes after this test (not re-measured)

Written from general patterns with own reproductions in
`tests/bench/second_test_generalisation.luau`; the 28 repositories were not
scanned or tuned on, so these fixes have not been measured on unseen code.

* RL002: the integer idioms `x ~= math.floor(x)`, `x == math.floor(x)`
  (also `math.ceil`) and `x % k ~= 0` / `== 0` for any literal `k` other than
  0 count as NaN checks; an ordering comparison that has to be true for the
  branch to run (`if x >= 1 and x <= 10 then`) accepts no NaN; a NaN check
  later in the same condition covers the uses earlier in it
  (`x < 1 or x % 1 ~= 0`). The rejecting range form (`if x < 1 or x > 10 then
  return end`) still lets NaN through and is still reported.
* RL001/RL004/RL003: `table.find(serverList, x)` (also `== nil`, `~= nil` and a
  local holding the result) is a membership check; a guard that returns
  inside a loop over a literal list of arguments (`for _, n in { a, b }`)
  checks every listed argument; a loop with `break` or `continue` does not.
* Handlers registered by a call named `onServerInvoke` / `onServerEvent`
  (any case) with a string and a function are found without configuration,
  and a file that calls such a wrapper counts as mentioning remotes, so the
  "scripts mention remotes but few handlers were recognised" hint can fire.
* Confidence: RL001 about arithmetic, a comparison or a string operation is
  at most medium unless the value is also kept (stored, a key, a loop bound).

Not fixed: the misses above (they need rules about task, ownership or
rate logic that a syntactic check cannot state), findings doubled by a place
file and its source copy, RL003 naming the wrong sink, checks made by
a domain parser, short-circuit and if-expression type checks, and predicate
helpers whose range comparison would also reject NaN.

