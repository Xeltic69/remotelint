-- RL004: a client value subtracted from a stat needs a check that rejects
-- values <= 0 (a negative cost adds currency, a zero price is free).
local R = game.ReplicatedStorage.Remotes

-- M3 (r07): a quantity multiplies a server price, only isfinite-checked.
R.Buy1.OnServerEvent:Connect(function(player, id, qty)
	if Cooldown.active(player) then return end
	local def = Items[id]
	if not def then return end
	if typeof(qty) ~= "number" or not math.isfinite(qty) then return end
	local cash = player.leaderstats.Cash
	local cost = def.Price * qty
	if cash.Value < cost then return end
	cash.Value -= cost --@known-miss RL004
end)

-- Only an upper bound on the quantity.
R.Buy2.OnServerEvent:Connect(function(player, qty)
	if Cooldown.active(player) then return end
	if typeof(qty) ~= "number" or not math.isfinite(qty) or qty > 99 then return end
	player.leaderstats.Cash.Value -= Items.Sword.Price * qty --@known-miss RL004
end)

-- A lower bound >= 1: fine.
R.Buy3.OnServerEvent:Connect(function(player, qty)
	if Cooldown.active(player) then return end
	if typeof(qty) ~= "number" or not math.isfinite(qty) or qty < 1 or qty > 99 or qty % 1 ~= 0 then return end
	player.leaderstats.Cash.Value -= Items.Sword.Price * qty
end)

-- M4 (p07): a client price checked with `< 0` can still be 0.
R.Buy4.OnServerEvent:Connect(function(player, itemName, price)
	if Cooldown.active(player) then return end
	if typeof(price) ~= "number" or not math.isfinite(price) or price < 0 then return end
	local cash = player.leaderstats.Cash
	if cash.Value < price then return end
	cash.Value -= price --@known-miss RL004
	giveItem(player, itemName)
end)

-- p15: upper bound only.
R.Sell1.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or not math.isfinite(amount) then return end
	if amount > 100 then return end
	player.leaderstats.Cash.Value -= amount * 5 --@known-miss RL004
end)

-- `<= 0` rejected: fine.
R.Sell2.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount ~= amount or amount <= 0 or amount > 100 then return end
	player.leaderstats.Cash.Value -= amount
end)

-- Cluster H (Bows): a table slot decremented by a client amount that is
-- only checked against the stock.
R.DestroyBows.OnServerEvent:Connect(function(player, list)
	if Cooldown.active(player) then return end
	if type(list) ~= "table" then return end
	local bows = getBows(player)
	for _, v in list do
		if type(v) ~= "table" or type(v.amount) ~= "number" then return end
		if bows[v.id] == nil or v.amount > bows[v.id] then return end
		bows[v.id] = bows[v.id] - v.amount --@known-miss RL004
	end
end)

-- M15 (r05): the server price: fine.
R.Buy5.OnServerEvent:Connect(function(player, id)
	if Cooldown.active(player) then return end
	local def = Items[id]
	if not def then return end
	local cash = player.leaderstats.Cash
	if cash.Value < def.Price then return end
	cash.Value -= def.Price
end)

-- A local counter is not player state: fine.
R.Local.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "number" or amount ~= amount then return end
	local left = 10
	left -= amount
	print(left)
end)
