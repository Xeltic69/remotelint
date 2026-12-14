# Confidence levels and what counts as a guard

Every finding carries a **confidence**: how sure remotelint is that it is a real,
exploitable problem and not a style remark.

| Confidence | Meaning | Level |
|---|---|---|
| `high` | A definite exploit shape: no relevant check exists anywhere in the handler (a client number added to currency, damage to a client-chosen target with no distance check, a kick with no admin check). | the rule's level, `error` where the rule says so |
| `medium` | A check exists but does not protect the reported use (it comes after it, covers only some paths, has the wrong direction, bounds one side only), or the value reaches the sink through a field or a helper. | at most `warning` |
| `low` | Small impact or an indirect match (a wrong type only makes the handler throw, a `MarketplaceService` call, costly work behind a helper). | `note` |

Some rules cap confidence by context rather than by shape:

* **Not the shipped game.** Findings in a folder named `benchmark(s)`,
  `bench`, `test(s)`, `testing`, `spec(s)`, `fixture(s)`, `mock(s)`,
  `example*` (also `example-games`), `demo(s)`, `sample(s)`, `reference(s)`,
  `vendor(ed)` or `third_party`, or in a `.spec.`/`.test.` file, are capped
  at `low` and say so in the message.
* **Who can use the handler.** A finding in code that only owners, admins or
  listed users reach is `low` ("only owners, admins or listed users pass the
  sender check"). That covers `isAdmin(player)`, a rank in a group, a
  comparison with `game.CreatorId`, a membership in a list named like an
  owner or allow list (`table.find(Settings.GuiOwners, plr.Name)`, `Admins[plr.UserId]`),
  and a same-file helper (`isOwner(plr)`) whose body does one of those. A
  deny list (`table.find(Banned, plr.Name)`) is not a rights check. RL001/RL002
  findings of a handler that lets only one fixed player through
  (`if player ~= Owner then return end`) are `low` as well.
* **RL001 about arithmetic, comparison or concatenation is `medium` at most.**
  A wrong type there makes the handler throw; it is `high` only when the value
  is also kept (see the next point).
* **RL001 needs a consequence to be high.** A value that is only indexed,
  iterated or computed with, and never reaches a state write, a sink or a
  client-chosen target of the same handler, is `medium`: a wrong type most
  likely only makes the handler throw. A raw value stored in server state
  (assigned to a non-local, or handed to a `Set*`/`Save*`/`Insert*` call),
  used as a table key in a write or as a loop bound, a broken guard, or a
  value that also has an RL003/RL004 finding stays `high`.
* **RL006 is graded by what a silent client stalls** (loop: `high`, plain
  call: `medium`, spawned thread, `pcall`, wrapper or spec file: `low`), and a
  loop in a named function that nothing in the scanned code calls (no other
  mention of the name in the file or in any scanned script) is `low`: it is
  not on any handler path. A library method that is only called by games you
  do not scan is graded `low` for that reason.

### Which folders count (the scan root does not matter)

The folder names above are read from the path **relative to the project
root**: the nearest folder with a `.git` between the file and the scan root,
or the scan root itself when there is none. So a repository gets the same
grades whether you scan the repository or a folder above it (a corpus folder
named `samples` that holds several repositories does not cap them), and
folders above the project never count. Scanning a folder *inside* a
project (`remotelint examples/rojo-game`) treats that folder as the game:
only the folders below it count, so an example project scanned on its own
is graded like a game. Scan the whole repository to have `examples/` capped.

Only `high` findings can be errors, and uncertain shapes are never above `note`/`warning`.
The text report ends every line with `(high confidence)`, the JSON report has a
`confidence` field, SARIF results carry `properties.confidence` and a `rank`
(high 90, medium 60, low 25), and the desktop app shows a Confidence column and
a "Confidence: low+ / medium+ / high+" filter.

Findings that come through a call are never `high` unless the shape is definite
whatever the checks are (damage, a currency gain): a helper, a module or a
return value in between makes a `medium`. Client-chosen entities (a client id
that picks a server object that is then changed) are `medium`; a client name
stored as the equipped item is `low`. See [following.md](following.md).

## Choosing what you see

```toml
# remotelint.toml
min_confidence = "medium"   # low (default) | medium | high
```

`remotelint --min-confidence high` does the same on the command line and wins over the file.
`--fail-on` still works on levels, so `--min-confidence medium --fail-on warning`
fails a build only on findings that are both likely and serious.

## What counts as a guard (0.8.0)

A check protects a use only when it **dominates** it:

* it comes **before** the use (a check after the use is reported as misplaced),
* it stands in a block that still holds at the use (a check inside
  `if player.UserId % 2 == 0 then ... end` does not protect code after that `if`),
* it has the **right direction**: in `if typeof(x) == "number" then return end` the
  condition rejects numbers, `if x < 1 or x > 99 then return end` rejects what
  is outside the range, `if x < 1 and x > 99` rejects nothing. Conditions are
  evaluated for the branch they guard (`or` of failures after an early exit,
  `and` of successes inside a positive branch).

Equivalent shapes are understood: `assert(...)`, `error(...)` as the exit, an
`else` that leaves, a copy of the argument (`local copy = x`), a distance kept in
a local (`local dist = (a - b).Magnitude`), `rawget`, and a **same-file helper
function**: a helper such as `local function inRange(v, a, b) return v >= a and v <= b end`
is judged by what its body checks, not by its name, so `isValid` that returns
`true` checks nothing. Validators from another file or from `remotelint.toml`
are still trusted by name.

Limits: a one-sided bound (`if x > 99 then return end` only) is accepted for the
upper side only, `a and b` rejections that cannot both hold are not
recognised, and the analysis stays syntactic: it does not evaluate your helper
functions with values.
