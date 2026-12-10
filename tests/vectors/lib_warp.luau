-- Warp (https://github.com/imezx/Warp). 1.0: `Warp.Server("Remote"):Connect(
-- function(player, ...))`; 1.1: `Warp.Server().Connect("Remote", function(player,
-- ...))` (src/Server/init.luau, `Server.Connect`). Arguments are not typed.
local Warp = require(game:GetService("ReplicatedStorage").Packages.Warp)

local Remote = Warp.Server("Remote")
Remote:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

local Server = Warp.Server()
Server.Connect("Buy", function(player, item)
	print(item.Name)
end)

Server.Once("Hello", function(player, message)
	print(message:upper())
end)

-- Chained 1.0 and 1.1 forms.
Warp.Server("Chained"):Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

Warp.Server().Connect("Gift", function(player, amount)
	player.leaderstats.Coins.Value += amount
end)
