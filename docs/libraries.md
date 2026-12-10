# Networking libraries

Many Roblox games do not connect `RemoteEvent.OnServerEvent` themselves but
use a networking library. remotelint recognises the **server-side receive
shapes** of the libraries below. Each was checked against its source code
(links pinned to the commit or tag that was read on 2026-12-11); client-side
listeners are never treated as handlers.

Popularity (GitHub stars on 2026-12-11; code-search hits for a typical
server call are a rough usage signal):

| Library | Repository | Stars | Status |
|---|---|---|---|
| Net, Comm (RbxUtil) | [Sleitnick/RbxUtil](https://github.com/Sleitnick/RbxUtil) | 481 | active |
| Blink | [1Axen/blink](https://github.com/1Axen/blink) | 208 | active (v0.18.9) |
| Zap | [red-blox/zap](https://github.com/red-blox/zap) | 193 | active (0.6.x) |
| ByteNet | [ffrostfall/ByteNet](https://github.com/ffrostfall/ByteNet) | 188 | v0.4.3; `master` reworked |
| BridgeNet2 | [ffrostfall/BridgeNet2](https://github.com/ffrostfall/BridgeNet2) | 71 | v1.0.0 |
| Red | [red-blox/Red](https://github.com/red-blox/Red) | 55 | archived |
| Warp | [imezx/Warp](https://github.com/imezx/Warp) | 34 | active (1.1 pre-releases) |
| Packet | [DevForum](https://devforum.roblox.com/t/packet-networking-library/3573907) (Suphi Kaner) | n/a | distributed outside GitHub |

## What "typed" means

For the schema-based libraries (Blink, Zap, ByteNet, Packet) the generated
or built-in deserializer reads every value with the declared type, so a
string never arrives where a number was declared. For their handlers
**RL001 is not reported**. Nothing else is assumed:

* **RL002 (NaN/infinity)** is not reported for typed arguments either,
  because remotelint does not read the schema and cannot tell an integer
  field (always finite) from a float field. Float fields (`f32`/`f64`,
  `float32`/`float64`, `NumberF32`/`NumberF64`) are read with
  `buffer.readf32`/`readf64` and **can be NaN or infinity** unless the
  schema declares a range (Blink and Zap only). Check float fields in the
  schema or in the handler.
* **RL004 (sinks)** stays: a declared type is not a server-side decision
  about the value (a `u8` damage of 255, a float position anywhere).
* **RL003 (Instance ownership)** stays: no library checks that an Instance
  argument belongs to the sending player.
* `unknown` / `Any` fields carry any value and are not type-checked by the
  library; remotelint cannot tell them apart from typed fields (possible
  missed RL001).

Red 2.0 runs the event's user-supplied `Validate` function before the
listener; remotelint treats its arguments as typed like the libraries above.

## Shapes per library

Unless noted, the handler's first parameter is the sending Player and the
later parameters are client-controlled. "Same file" means the object must be
created in the scanned file (a local or field such as `self.Comm`); objects
created in another module are not followed.

### ByteNet

* Server: `packets.buy.listen(function(data, player) ... end)`. **The data
  comes first and the Player second**:
  `run_listener(listener, value, player)` in
  [src/process/read.luau](https://github.com/ffrostfall/ByteNet/blob/v0.4.3/src/process/read.luau)
  (same on `master`,
  [src/process/read.luau](https://github.com/ffrostfall/ByteNet/blob/fbdb156/src/process/read.luau)).
  A packet carries one value, so only the first parameter is client data.
* `listen` registers a listener on both sides
  ([src/packets/packet.luau](https://github.com/ffrostfall/ByteNet/blob/v0.4.3/src/packets/packet.luau));
  it counts only in a file without client evidence (see below), and in a
  file that does not mention `ByteNet` only when the second parameter is
  named like a player (`player`, `plr...`, `sender`), because `x.listen(fn)`
  is a common name.
* Typed. Checks done by the reader (`master`,
  [src/data_types](https://github.com/ffrostfall/ByteNet/tree/fbdb156/src/data_types)):
  `float32`/`float64` read raw (NaN passes); `string` has a 16-bit length
  (up to 65535 bytes, no smaller limit); `inst` returns the value only if
  `typeof(ref) == "Instance"`, else nil (no ownership); `unknown` returns any
  value.

### Blink

* Generated server module:
  `Net.Buy.On(function(Player, ...) end)` for events and functions
  (`Casing.On`, `On`/`on` depending on the casing option;
  [src/Generator/init.luau](https://github.com/1Axen/blink/blob/86b04ef/src/Generator/init.luau),
  `ListenerArguments` puts `Player` first on the server).
* Recognised as `<module>.<Event>.On(fn)` where `<module>` is a local bound to
  `require(...)` in the same file. If a segment of the require path names a
  server module (contains `server`, as in `Server`, `ServerNet` or
  `net_server`; not `ServerScriptService`, `ServerStorage` or a word such as
  `Observers`) the call always counts; otherwise only when the first
  parameter is named like a player (client modules call
  `On(function(data))`). A module that only lives under ServerScriptService
  (`require(ServerScriptService.Events)`) therefore needs the player-like
  name. Not in files with client evidence.
* Typed. Generated checks
  ([src/Generator/Prefabs.luau](https://github.com/1Axen/blink/blob/86b04ef/src/Generator/Prefabs.luau)):
  ranges only when declared; a float range is written
  `if not (x >= min)`, which also rejects NaN; strings have a 16-bit length
  unless a range is declared; `Instance(Class)` checks
  `typeof(x) == "Instance"` and `IsA(Class)`, not ownership.
* The polling API (`Iter`) is not modelled.

### Zap

* Generated server module: `Net.Buy.SetCallback(function(player, ...) end)`
  (single listener) or `Net.Buy.On(function(player, ...) end)` (many
  listeners), casing `SetCallback`/`setCallback`/`set_callback` and `On`/`on`;
  callbacks are called as `cb(player, values)`
  ([zap/src/output/luau/server.rs](https://github.com/red-blox/zap/blob/8cd17ab/zap/src/output/luau/server.rs)).
  Recognised like Blink.
* Typed. Range checks are `assert(x >= min)` / `assert(x <= max)` and only
  emitted when the IDL declares a range (`push_range_check` in
  [zap/src/irgen/mod.rs](https://github.com/red-blox/zap/blob/8cd17ab/zap/src/irgen/mod.rs));
  `f32`/`f64` have "no hard range"
  ([docs/config/types.md](https://github.com/red-blox/zap/blob/8cd17ab/docs/config/types.md));
  `string.utf8` is checked with `utf8.len`; non-optional Instances must be
  non-nil and, with a class, pass `IsA`
  ([zap/src/irgen/des.rs](https://github.com/red-blox/zap/blob/8cd17ab/zap/src/irgen/des.rs)).
* The polling API (`Iter`) is not modelled.

### BridgeNet2

* `local bridge = BridgeNet2.ServerBridge("Buy")` (or `ReferenceBridge`, also
  in a table field), then `bridge:Connect(function(player, content))`,
  `bridge:Once(...)` and `bridge.OnServerInvoke = function(player, content)`
  ([src/Server/ServerBridge.luau](https://github.com/ffrostfall/BridgeNet2/blob/v1.0.0/src/Server/ServerBridge.luau)).
  The constructor can also be chained:
  `BridgeNet2.ServerBridge("Buy"):Connect(fn)`. Same file only.
  `ReferenceBridge` exists on both sides and counts only in files without
  client evidence.
* Not typed: `content` is any value (RL001 applies).
* `bridge:RateLimit(n)` in the same file counts as a rate limit (RL005) for
  `:Connect` and `:Once` handlers only: `RateLimitActive` is checked in the
  `:Connect` wrapper (`:Once` goes through `:Connect`), but the
  `OnServerInvoke` dispatch (`ServerProcess.connect` in the constructor)
  never checks it, so `bridge.OnServerInvoke` stays subject to RL005.
  `bridge:DisableRateLimit()` turns the limit off again; the last of the two
  calls in the file wins (source order, not control flow). Inbound
  middleware is not modelled.

### Warp

* 1.0: `local Remote = Warp.Server("Remote")`, then
  `Remote:Connect(function(player, ...))` / `Remote:Once(...)`
  ([docs/api/1.0/server.md](https://github.com/imezx/Warp/blob/fb28e9a/docs/api/1.0/server.md)),
  or chained: `Warp.Server("Remote"):Connect(fn)`.
* 1.1: `local Server = Warp.Server()`, then
  `Server.Connect("Remote", function(player, ...))` / `Server.Once(...)`
  (`Server.Connect` in
  [src/Server/init.luau](https://github.com/imezx/Warp/blob/fb28e9a/src/Server/init.luau)),
  or chained: `Warp.Server().Connect("Remote", fn)`.
* The constructor must be called on a name containing `Warp`, in the same
  file. Not typed. Warp 1.1 `Server.useSchema` and the 1.0 `rateLimit` option
  are not modelled (possible RL001/RL005 false positives with a schema or
  rate limit); `Warp.fromServerArray` is not followed.

### Net (RbxUtil)

* `local Net = require(...Net)`; `Net:Connect("Buy", function(player, ...))`,
  `Net:ConnectUnreliable(...)` and `Net:Handle("GetPrice", function(player, ...))`
  ([modules/net/init.luau](https://github.com/Sleitnick/RbxUtil/blob/5437776/modules/net/init.luau)).
  The require path must end in `Net` and the first argument must be a string
  literal. `Net:Connect` connects `OnClientEvent` on the client, so it counts
  only in files without client evidence; `Net:Handle` is server-only.
* `Net:RemoteEvent("X").OnServerEvent:Connect(...)` is a plain remote and was
  already recognised. Not typed.

### Comm (RbxUtil)

* `ServerComm.new(parent, namespace)` (callee ending in `ServerComm.new`, for
  example `Comm.ServerComm.new`), then `comm:BindFunction("Name", function(player, ...))`
  and `comm:CreateSignal("Name")` whose `:Connect(function(player, ...))`
  connects `OnServerEvent`, also chained:
  `self.Comm:CreateSignal("Name"):Connect(fn)`
  ([modules/comm/Server/ServerComm.luau](https://github.com/Sleitnick/RbxUtil/blob/5437776/modules/comm/Server/ServerComm.luau),
  [RemoteSignal.luau](https://github.com/Sleitnick/RbxUtil/blob/5437776/modules/comm/Server/RemoteSignal.luau)).
  Same file only. Not typed.
* `WrapMethod`, `CreateProperty` and middleware are not modelled. Knit
  services use Comm internally and are recognised through their own shapes.

### Packet (Suphi Kaner)

* `local useItem = Packet("UseItem", Packet.NumberU8, ...)`, then
  `useItem.OnServerEvent:Connect(function(player, ...))` and
  `packet.OnServerInvoke = function(player, ...)`. These are the remote
  shapes remotelint already knew; a handler counts as Packet-typed when the
  remote path, or its root, is a Packet object, the Packet module, a table
  constructor whose fields are **all** Packet objects, or a local bound to
  `require(...)` of a path ending in a name that contains `packet` (for
  example `Packets.UseItem.OnServerEvent`). In a table that mixes Packet
  objects with plain RemoteEvents only the Packet fields are typed. A
  folder of plain RemoteEvents required under a `packet` name is still
  taken as typed (possible missed RL001). Messages for Packet-typed
  handlers say `Packet OnServerEvent` / `Packet OnServerInvoke`.
* Typed. The original is distributed on the DevForum and the Creator Store;
  the source was read from a public copy with credited quality-of-life
  changes,
  [KashTheKing/library packages/src/Packet](https://github.com/KashTheKing/library/tree/3237637/packages/src/Packet)
  (`Types/init.luau`): `NumberF32`/`NumberF64` read raw (NaN passes),
  `String` has an 8-bit length (`StringLong` 16-bit), and `Instance` is
  taken from the received instance list **without a typeof check**
  (`ReadInstance`), so an Instance argument is not guaranteed to be an
  Instance.

### Red 2.0 (archived)

* `Event:Server():On(function(Player, ...))` and the documented form
  `local MyEvent = require(Events.MyEvent):Server()` then
  `MyEvent:On(function(Player, ...))`
  ([docs/guide/events/server.md](https://github.com/red-blox/Red/blob/9ceac4c/docs/guide/events/server.md));
  the server runs `pcall(self.Validate, ...)` before the listeners
  ([lib/Event/Server.luau](https://github.com/red-blox/Red/blob/9ceac4c/lib/Event/Server.luau)).
  Treated as typed.
* The object `:Server()` is called on must be an event declared with
  `Red.Event(name, Validate)` in the same file (`Red` or a module required
  as `...Red`), a required module, or a field of one (`Events.Buy`). Red
  declares one event per shared module
  ([docs/guide/events/declaring.md](https://github.com/red-blox/Red/blob/9ceac4c/docs/guide/events/declaring.md)),
  and what that module returns is not read, so any required module with a
  `:Server():On(fn)` shape is taken as a Red event (possible missed RL001
  for a non-Red module with the same method names). Other receivers (an
  unbound name, `Signal.new()`, an instance path) are not Red handlers.
* `Red.Function(...):SetCallback`, `Red.SharedEvent` and Red 1.x
  (`Red.Server(...)`) are not modelled.

## Client evidence

Calls that also register client-side listeners (`Net:Connect`, ByteNet
`listen`, generated Blink/Zap `On`/`SetCallback`, BridgeNet2
`ReferenceBridge`) are only taken as server handlers in a file that has
none of these names: `LocalPlayer`, `FireServer`, `InvokeServer`,
`OnClientEvent`, `OnClientInvoke`. Client folders and `*.client.lua(u)`
files are skipped before that, as for every handler.

## Not covered

* Objects created in another module (a shared `Bridges` or `Remotes`
  module) for BridgeNet2, Warp and Comm; Blink/Zap/ByteNet/Packet do not need
  this because their call shapes or require paths identify them.
* Validation inside library middleware, Warp schemas and IDL ranges are not
  read; what a Red `Validate` function checks is not read either (it is
  trusted as a type check).
* Other libraries (for example FastNet2, NetRay, Jolt, relay): too little
  public use found on 2026-12-11.

Golden vectors: [`tests/vectors/lib_*.luau`](../tests/vectors), including
negative cases (`lib_negative`, `lib_client_context`, `*_hint`).
