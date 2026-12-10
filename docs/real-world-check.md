# Real-world check (2026-12-10, remotelint v0.1.0)

Public open-source Roblox game repositories were shallow-cloned and scanned
with default settings (no config). Every finding was reviewed by hand in its
source context. Nothing from these repositories was executed.

## Repositories

| Repository | Commit | Files scanned | Handlers | Findings | Set |
|---|---|---|---|---|---|
| [Kampfkarren/zombie-strike](https://github.com/Kampfkarren/zombie-strike) | 9a3497e | 309 (191 client skipped) | 55 | 6 | tuning |
| [beters02/Evostrike](https://github.com/beters02/Evostrike) | 221a3a2 | 220 (100 client skipped) | 63 (+2 unresolved) | 10 | tuning |
| [l0exy1h/Operation-Scorpion](https://github.com/l0exy1h/Operation-Scorpion) | 1be1c9f | 187 (5 parse errors) | 21 | 5 | tuning |
| [jll123567/ruinexGameScripts](https://github.com/jll123567/ruinexGameScripts) | 933efc1 | 5 | 6 | 1 | tuning |
| [voximity/brick-building-game](https://github.com/voximity/brick-building-game) | a354fd5 | 9 | 2 | 1 | tuning |
| [tommyscholly/wave](https://github.com/tommyscholly/wave) | fbe573e | 240 | 15 (+1 unresolved) | 4 | tuning |
| [FajarFnyaFerrary/district](https://github.com/FajarFnyaFerrary/district) | c651f02 | 73 | 3 | 0 | tuning |
| [yan3321/roblox-code](https://github.com/yan3321/roblox-code) | 39c9652 | 8 | 2 | 0 | tuning |
| [icodewithmaplesyrup/Throw](https://github.com/icodewithmaplesyrup/Throw) | c6875c1 | 31 | 14 | 3 | holdout |
| [wallwpcab/Roblux_sample_game](https://github.com/wallwpcab/Roblux_sample_game) | 86bce91 | 4 | 2 | 3 | holdout |
| [u-train/banana-arc](https://github.com/u-train/banana-arc) | 6d5faf9 | 40 | 1 | 2 | holdout |
| **Total** | | **1126** | **184 (+3)** | **35** | |

"Tuning" repositories were used to fix false positives during development
(lowercase `:connect` support was added after the first scan; the first
full pass then gave 48 findings; fixes: self-damage no longer counts as costly
for RL005, lookups like `GetPlayerByUserId(id)` no longer count as sink flow
for RL004, `seen[player] = true` counts as a debounce). The "holdout" repositories were scanned once after the last rule
change and not used for tuning.

## Verdicts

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
All six FP/unclear findings are RL005 (the note-level rule). Without RL005:
24 findings, 16 TP, 8 low impact, 0 FP.

Recall was not measured (there is no labelled ground truth); the rules are
deliberately conservative and miss, for example, vararg arguments (`...`),
validation in called functions, and handlers wrapped in other calls.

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
