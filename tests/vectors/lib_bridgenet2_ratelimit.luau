-- BridgeNet2 v1.0.0 rate limits (https://github.com/ffrostfall/BridgeNet2,
-- src/Server/ServerBridge.luau). `bridge:RateLimit(n)` sets `RateLimitActive`,
-- which only the `:Connect` wrapper checks; the OnServerInvoke dispatch
-- (`ServerProcess.connect` in the constructor) never does, and
-- `bridge:DisableRateLimit()` turns the limit off again.
local BridgeNet2 = require(game:GetService("ReplicatedStorage").Packages.BridgeNet2)

-- RL005 stays on OnServerInvoke although the bridge is rate-limited.
local Buy = BridgeNet2.ServerBridge("Buy")
Buy:RateLimit(5)
Buy.OnServerInvoke = function(player, amount)
	player.leaderstats.Coins.Value += amount
end

-- RL005: the limit was disabled after it was set.
local Sell = BridgeNet2.ServerBridge("Sell")
Sell:RateLimit(5)
Sell:DisableRateLimit()
Sell:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- No RL005: the limit is active for `:Connect`.
local Craft = BridgeNet2.ServerBridge("Craft")
Craft:RateLimit(5)
Craft:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- Chained constructor: same handler as with a local.
BridgeNet2.ServerBridge("Gift"):Connect(function(player, content)
	player.leaderstats.Coins.Value += content
end)
