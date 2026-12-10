-- RbxUtil Comm (https://github.com/Sleitnick/RbxUtil, modules/comm/Server):
-- `ServerComm:BindFunction(name, fn)` and `ServerComm:CreateSignal(name)`
-- whose `:Connect(fn)` is OnServerEvent; both pass `(player, ...)`.
local ServerComm = require(game:GetService("ReplicatedStorage").Packages.Comm).ServerComm

local comm = ServerComm.new(game:GetService("ReplicatedStorage"), "Shop")
comm:BindFunction("GetPrice", function(player, item)
	return item.Price
end)

local bought = comm:CreateSignal("Bought")
bought:Connect(function(player, amount)
	if typeof(amount) == "number" then
		player.leaderstats.Coins.Value += amount
	end
end)

-- Chained signal, as in Knit-style services: `self.Comm:CreateSignal(name):Connect(fn)`.
local Service = {}
function Service:Start()
	self.Comm = ServerComm.new(game:GetService("ReplicatedStorage"), "Deck")
	self.Comm:CreateSignal("CardPlayed"):Connect(function(player, cardId)
		print(cardId.Name)
	end)
end
