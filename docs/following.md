# Following client values across functions and modules

A handler rarely does everything itself. It calls a helper, a service module
or a method of an object, and the dangerous line (`Coins.Value -= cost`,
`target:Destroy()`) is somewhere else. Since 0.8.0 remotelint follows the
client's values there, inside the scanned tree and nowhere else.

## What is followed

| Shape | Example | Reported as |
|---|---|---|
| A helper of the same file that receives a client value | `takeCoins(player, cost)` | RL004 at the sink line in the helper |
| A helper of a helper (up to 4 levels) | `applyFee(player, fee)` calls `deduct(player, fee)` | RL004, message names the chain `applyFee() -> deduct()` |
| A function of another module found through `require` | `local Wallet = require(script.Parent.Wallet)`, `Wallet.charge(player, amount)` | at the call in the handler |
| A method of a module's class or service | `Wallet:charge(player, amount)`, `self.Server:Buy(player, id)` | at the call |
| A method called on an object a lookup returned | `Rounds[roundId]:Play(move)`, `Book.get(id):Settle(move)` | at the call |
| A handler that lives in another module | `Remote.OnServerEvent:Connect(Handlers.buy)` | at the registration, the message gives the module line |
| A return value built from an argument | `local total = priceOf(item, qty)` | the local carries the client value; checks made inside the helper carry over |
| A custom registration wrapper | `Net.listen(remote, function(player, x) ... end)` | list it under `listeners` (see below) |
| A registration by string | `network:create("donate", "RemoteFunction", "OnServerInvoke", function(player, amount) ... end)` | found without configuration: any call with an `"OnServerEvent"`/`"OnServerInvoke"` string and a function (not with a `Bindable*` class string) |
| A registration wrapper named after the member | `Net.onServerInvoke("Name", function(player, x) ... end)`, `net:OnServerEvent("Name", fn)` | found without configuration: the call is named `onServerEvent`/`onServerInvoke` (any case), the first argument is a string and the last is a function or a name |
| A decoder | `local d = msgpack.decode(blob)`, `HttpService:JSONDecode(s)`, `buffer.readu32(b, 0)` | the decoded value is the client's value; own decoders go under `decoders` |

What a helper does with a parameter is summarised once per function (and cached
for the whole scan): sinks (RL004), changes of a client Instance (RL003), damage
to a client-chosen target (RL003), actions on a client-chosen Player (RL003) and
uses that need a type check, namely a table slot written under the client's key,
a loop bound, and storing the raw value (RL001). At the call, the effect is
applied to the client values that flow into the arguments: it is reported only
when the checks the handler made *before the call* (and the checks inside the
helper) do not stop it. A helper that validates its own parameter silences the
report; a check in the handler before the call does too.

A function that returns (part of) its argument hands the argument's checks on:
`local n = clampQty(qty)` where `clampQty` returns `math.clamp(q, 1, 99)` gives
a local that is bounded and has a lower bound. A function that returns
`q * 2` hands on the client value without checks.

## How modules are found

`require(...)` is resolved against the scripts of the scan itself: the files
under the scanned folders (client folders and vendor folders are not scanned
and so not followed), or the scripts of the same place file.

* `script.Parent.Shop`, `script.Parent.Parent.Services.Shop`, `script.Shop`,
  `"./Shop"`, `"../shared/Shop"` are matched exactly against the folder (or
  instance) path of the requiring script. `init.luau` stands for its folder.
* `ReplicatedStorage.Shared.Shop`, `game:GetService("ServerScriptService").Shop`,
  `:WaitForChild(...)` chains and other paths are matched by the longest tail of
  names. If two modules match equally well, the nearest one wins when that is
  unambiguous. **An ambiguous name is not followed**, so a wrong module is never
  read.
* A module is parsed only when a call needs it, once per scan, and only if it is
  smaller than 512 KiB.
* Functions are found as `function M.f`, `function M:f`, `M.f = function`,
  `local function f` exported with `M.f = f`, and in `return { f = f }`. A module
  that returns a function is followed through `local handle = require(...)`.
* A method called on an object is looked up by its name in the file and in up to
  12 required modules, and only when exactly one function of that name exists;
  common Instance and library method names (`Destroy`, `Connect`, `Get*`, ...) are
  never looked up.

## Limits

* At most 4 levels of helpers below a handler; a function that is already being
  followed is not entered again (modules that require each other are fine).
* Results are cached per function. A summary that was cut short by the depth
  limit is not cached.
* Values stored in a table and read in another function, closures that capture
  client values, `pcall(fn, value)`, `task.spawn(fn, value)` and calls through a
  variable that holds a function are not followed.
* Only modules in the scanned tree are read. A `require` of an asset id, a
  package or a path outside the scan is not followed, and the handler is then
  analysed without the helper.
* Findings in another module are reported at the call (or registration) in the
  scanned script, because a suppression comment (`-- remotelint-ignore: RL004`)
  and a fingerprint need a place in that script.

## Client-chosen entities and equipped items (RL003)

A client id that picks an object out of a server table and then changes it with
client data is a missing ownership check:

```lua
Remote.OnServerEvent:Connect(function(player, entityId, label)
	local e = Entities[entityId]   -- any entity, not only the player's
	e.Label = label
end)
```

It is reported (RL003, medium confidence) when all of these hold:

* the key is a client argument and the table is not keyed by the sender (not
  `Entities[player]`, not `data.Pets[id]` where `data` comes from the sender);
* the object is changed (`e.Field = v`, `Table[id].Field = v`, or a method
  call `e:Move(v)` / `Table[id]:Move(v)` / `getEntity(id):Move(v)`) with a client
  value other than the id;
* the sender is not handed to the method or written into the change;
* no condition before the use names both the id (or the object) and the
  sender, or an ownership word (`Owner`, `Turn`, `Team`, `Member`, `Inventory`,
  `Unlocked`, `Host`, ...); the handler has no admin or permission check.

A client name stored as the sender's equipped item (`player.Data.Equipped.Value =
itemName`, `player:SetAttribute("EquippedSkin", skin)`) with no such condition is
reported as a note (low confidence): any item can be equipped without owning it.
Names that only say "selected" or "current" are not read as equipment, because
selecting a map or a team is often free.

A condition that mentions the id (or the object) together with the sender counts even
when it only guards one branch: this is deliberately conservative and misses some
real cases.

Not reported: ids that only select (`e.Open = true`), objects the sender's
own data holds, methods that receive the sender (`round:MakeMove(player, move)`),
and anything behind an owner or turn comparison.
