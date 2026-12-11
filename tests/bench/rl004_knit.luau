-- RL004 through a Knit client method that delegates to the server method
-- (`self.Server:X`).
local Knit = require(game.ReplicatedStorage.Packages.Knit)
local Shop = Knit.CreateService({ Name = "Shop", Client = {} })

function Shop:AddCoins(player, amount)
	player.leaderstats.Coins.Value += amount --@expect RL004:error
end

function Shop:AddReward(player, id)
	local reward = Rewards[id]
	if not reward then return end
	player.leaderstats.Coins.Value += reward
end

function Shop.Client:AddCoins(player, amount)
	return self.Server:AddCoins(player, amount)
end

function Shop.Client:AddReward(player, id)
	return self.Server:AddReward(player, id)
end

return Shop
