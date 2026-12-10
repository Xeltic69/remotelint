-- Handler discovery: all supported forms.
local function onBuy(player, item)
	return item.Price -- expect RL001 (named local function)
end
Remotes.Buy.OnServerEvent:Connect(onBuy)

local onSell = function(player, item)
	return item.Price -- expect RL001 (local = function)
end
Remotes.Sell.OnServerEvent:Once(onSell)

local Handlers = {}
function Handlers.trade(player, offer)
	return offer.Coins -- expect RL001 (module function)
end
Remotes.Trade.OnServerEvent:Connect(Handlers.trade)

Remotes.GetData.OnServerInvoke = function(player, slot)
	return slot.Data -- expect RL001 (OnServerInvoke)
end

local function getShop(player, page)
	return page.Items -- expect RL001 (OnServerInvoke by name)
end
Remotes.GetShop.OnServerInvoke = getShop

-- Wrapped handlers cannot be analysed (counted as unresolved): no findings.
Remotes.Wrapped.OnServerEvent:Connect(RateLimit.wrap(function(player, x)
	return x.y
end))

-- Client-side connections are ignored.
Remotes.Update.OnClientEvent:Connect(function(data)
	print(data.x)
end)
