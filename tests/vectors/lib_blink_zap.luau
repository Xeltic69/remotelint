-- Blink (https://github.com/1Axen/blink) and Zap (https://github.com/red-blox/zap)
-- generate a server module whose listeners get `(Player, ...)`:
-- Blink `Net.Event.On(function(Player, Data))` (src/Generator/init.luau),
-- Zap `Net.Event.SetCallback` / `.On` (zap/src/output/luau/server.rs). The
-- generated deserializer enforces types (RL001 off); ranges and NaN are only
-- checked when the IDL declares a range, so RL004 stays.
local Net = require(game:GetService("ServerScriptService").Network.Server)

Net.Buy.On(function(Player, Amount)
	Player.leaderstats.Coins.Value += Amount
end)

Net.Equip.SetCallback(function(player, item)
	return item.Name
end)

-- Zap snake_case / camelCase casing.
Net.Drop.set_callback(function(player, tool)
	tool:Destroy()
end)

Net.Look.setCallback(function(player, target)
	player.Character:PivotTo(target)
end)
