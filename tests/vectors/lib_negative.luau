-- Look-alikes that are NOT server handlers.
local Signal = require(script.Parent.Signal)
local Net = require(script.Parent.Net)

-- A Signal named like a bridge: not created by BridgeNet2.
local bridge = Signal.new()
bridge:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- `Connect` on a local Net-like object without a string name.
Net:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- A server-only RemoteFunction-like method on an unrelated object.
local cache = {}
cache:BindFunction("Get", function(player, key)
	return key.Value
end)

-- Warp-like call on a non-Warp module.
local Server = require(script.Parent.HttpServer)
Server.Connect("/buy", function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- `:Server():On(fn)` on an object that is neither a Red event nor a
-- required module: not a Red handler.
local Thing = Signal.new()
Thing:Server():On(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)
