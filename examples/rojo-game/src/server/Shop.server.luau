-- Example server script with typical remote mistakes. Run:
--   remotelint examples/rojo-game
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Remotes = ReplicatedStorage:WaitForChild("Remotes")
local Items = require(ReplicatedStorage.Shared.Items)

-- Vulnerable: price and amount come from the client.
Remotes.Buy.OnServerEvent:Connect(function(player, itemId, amount)
	local item = Items[itemId]
	if not item then
		return
	end
	if typeof(amount) ~= "number" or amount < 1 then
		return
	end
	player.leaderstats.Coins.Value -= item.Price * amount
end)

-- Fixed version: integer, finite, bounded, rate limited.
local lastBuy = {}
Remotes.BuySafe.OnServerEvent:Connect(function(player, itemId, amount)
	local now = os.clock()
	if lastBuy[player] and now - lastBuy[player] < 0.25 then
		return
	end
	lastBuy[player] = now
	local item = Items[itemId]
	if not item then
		return
	end
	if typeof(amount) ~= "number" or amount ~= amount or amount < 1 or amount > 10 or amount % 1 ~= 0 then
		return
	end
	local coins = player.leaderstats.Coins
	if coins.Value < item.Price * amount then
		return
	end
	coins.Value -= item.Price * amount
end)

Remotes.DropTool.OnServerEvent:Connect(function(player, tool)
	tool.Parent = workspace -- client can pass any tool, including other players'
end)
