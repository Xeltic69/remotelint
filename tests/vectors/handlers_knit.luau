-- Knit services (https://sleitnick.github.io/Knit/docs/services): client
-- methods and RemoteSignals are server handlers; the first argument after
-- `self` is the calling Player.
local Knit = require(game:GetService("ReplicatedStorage").Packages.Knit)

local ShopService = Knit.CreateService({
	Name = "ShopService",
	Client = {
		Bought = Knit.CreateSignal(),
		Gift = Knit.CreateSignal(),
		Coins = Knit.CreateProperty(0),
	},
})

-- Method form: implicit self, `player` is the sender. RL002 on `amount`.
function ShopService.Client:AddCoins(player, amount)
	if typeof(amount) ~= "number" then
		return
	end
	player.leaderstats.Coins.Value += amount
end

-- Dot form: explicit self. Validated: no findings.
function ShopService.Client.GetPrice(self, player, itemId)
	if typeof(itemId) ~= "string" then
		return nil
	end
	return self.Server.Prices[itemId]
end

-- Assigned function: explicit self. RL003: kicks a client-chosen player.
ShopService.Client.Kick = function(self, player, target)
	target:Kick("bye")
end

-- Server-side only methods are not handlers.
function ShopService:GiveCoins(player, amount)
	player.leaderstats.Coins.Value += amount
end

function ShopService:KnitStart()
	-- RemoteSignal handler: RL004 (client value to Health), RL003 (no range check).
	self.Client.Bought:Connect(function(player, target, damage)
		if typeof(target) ~= "Instance" or typeof(damage) ~= "number" or damage ~= damage then
			return
		end
		if not target:IsDescendantOf(workspace) then
			return
		end
		target.Humanoid.Health -= damage
	end)
	-- Handler by name.
	ShopService.Client.Gift:Connect(onGift)
	-- Firing to clients and setting properties are not handlers.
	self.Client.Bought:Fire(Players:GetPlayers()[1], 1)
	self.Client.Coins:SetFor(Players:GetPlayers()[1], 5)
end

local function onGift(player, recipient)
	recipient.leaderstats.Coins.Value += 1
end

return ShopService
