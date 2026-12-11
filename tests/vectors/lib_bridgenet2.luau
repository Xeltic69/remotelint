-- BridgeNet2 v1.0.0 (https://github.com/ffrostfall/BridgeNet2,
-- src/Server/ServerBridge.luau): `bridge:Connect(function(player, content))`
-- and `bridge.OnServerInvoke = function(player, content)`. Content is not typed.
local BridgeNet2 = require(game:GetService("ReplicatedStorage").Packages.BridgeNet2)

local BuyBridge = BridgeNet2.ServerBridge("Buy")
local Bridges = {
	Drop = BridgeNet2.ServerBridge("Drop"),
	Shared = BridgeNet2.ReferenceBridge("Shared"),
}

-- RL001: `content` indexed without a type check. RL004 into currency. RL005:
-- the increment has no rate limit (field flow `content.amount`, since 0.6.2).
BuyBridge:Connect(function(player, content)
	player.leaderstats.Coins.Value += content.amount
end)

-- RL003: client Instance modified; built-in `:RateLimit` silences RL005.
Bridges.Drop:RateLimit(5)
Bridges.Drop:Connect(function(player, tool)
	tool:Clone().Parent = workspace
end)

-- ReferenceBridge: server listener in a file without client evidence.
Bridges.Shared:Once(function(player, item)
	print(item.Name)
end)

BuyBridge.OnServerInvoke = function(player, item)
	return item.Price
end
