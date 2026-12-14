# Synthetic mutation benchmark

`tests/synth.rs` measures accuracy without any human labelling. The truth of
every file it checks is known by construction.

Each `*.synth` file holds handler **templates**: small, self-written server
handlers that are safe because of a few tagged guard lines (type check,
finite check, bound, ownership check, rate limit, ...). The test generates
variants of every template, runs the CLI once over all of them and checks
each file against what must be true:

| variant | expectation |
|---|---|
| `safe` (all guards present) | no finding at all |
| `vuln` (the listed guards removed) | the guard's rule is reported |
| `remove:<g>` one guard removed | the guard's rule is reported |
| `late:<g>` guard moved behind the line it protects | reported |
| `branch:<g>` guard applied to half of the senders only | reported |
| `weak:<g>:<shape>` guard replaced by a broken one (inverted, always false, wrong variable, log only, ...) | reported |
| `alt:<g>:<shape>` guard replaced by another real shape of the same check (assert, alias, helper function, ternary, clamp, error exit, ...) | no finding at all |

"Reported" means: one of the guard's rules appears somewhere in the file
(each generated file holds one handler). The generic shapes per guard kind
are tables at the top of `tests/synth.rs`; a template can add its own.

## Template format

```
--@@ name style=plain vuln=low sender=player
--# guard rate RL005
--# guard type RL001,RL004 var=qty ty=number
--# guard low RL004 var=qty lo=1 hi=99
local last = {}
Remote.OnServerEvent:Connect(function(player, qty)
	local now = os.clock() --#g:rate
	...
	if typeof(qty) ~= "number" then return end --#g:type
	if qty < 1 or qty > 99 then return end --#g:low
	player.leaderstats.Coins.Value -= 25 * qty --#u
end)
```

* `--@@ name key=value...` starts a template. `style` is a free label shown
  in the report, `sender` the Player parameter name (default `player`),
  `vuln` the guard ids removed in the `vuln` variant (default: the first).
* `--# guard <id> <RULES> key=value...` declares a guard. The id is
  `<kind>` or `<kind>.<n>`; kinds with generic shapes are `type`, `finite`,
  `bound`, `low` (lower bound for decreases), `own`, `member`, `admin`,
  `rate` and `hit`; `check` and `custom` have none (`kind=custom` overrides
  the kind, for guards that cannot be moved or branched). `RULES` is a
  comma list of alternatives: the removal must produce one of them.
  Parameters: `var`, `ty`, `lo`, `hi`, `owner`, `tbl`, `target`, `tpos`,
  `lim`, `alt`, `altty`.
* `--#g:<id>` at the end of a line marks it as part of that guard (lines of
  one guard must be contiguous). `wrap=1` on the declaration marks a guard
  that wraps the code (`if ok then ... end`, opening and closing line tagged);
  it is never moved or branched.
* `--#u` marks the line the guards protect (guards are moved behind it). It
  must be a single, complete statement that is not a `return`.
* `--# weak|alt <id> <label> :: <text> [||| <prelude>]` adds a template
  specific broken or equivalent guard; `--# bad <id> :: <text>` replaces the
  default "removed" form of a guard (for example a value that the client
  chooses instead of a table lookup). `\n` and `\t` are escapes; the prelude
  is inserted at the top of the file.

Truth rules for new templates: every guard must be needed (removing it must
really be exploitable, a redundant guard makes a wrong expectation), the
`safe` variant must really be safe, and every `alt` shape must be a real
guard. A `weak` shape must leave the problem exploitable.

## Baseline

`baseline.txt` lists the failures that are accepted today:
`known-miss <variant> <rule>` (must report, does not) and
`known-fp <variant> <rule>` (must be silent, is reported). The test fails
when a failure is not in the file (accuracy got worse, or a new template needs
triage). A listed failure that is gone is only announced; refresh the file
after an improvement:

```
SYNTH_UPDATE=1 cargo test --test synth
```

`SYNTH_REPORT=report.md cargo test --test synth -- --nocapture` writes the
markdown report (recall and false positives per rule, per kind of mutation,
per template style, failures grouped by cause).
