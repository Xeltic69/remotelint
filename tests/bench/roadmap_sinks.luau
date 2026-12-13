-- Sinks from the 0.7.0 real-world check: admin actions, client-chosen class
-- names, relays to every client, weak guards and negative quantities.
local R = game.ReplicatedStorage.Remotes
local Market = game:GetService("MarketplaceService")
local function limited(p)
	return Cooldown.active(p)
end

-- Any client kicks anyone.
R.Kick.OnServerEvent:Connect(function(player, target)
	if limited(player) then return end
	if typeof(target) == "Instance" and target:IsA("Player") then
		target:Kick() --@expect RL003
	end
end)

-- The same action behind an admin gate is fine.
R.KickAdmin.OnServerEvent:Connect(function(player, target)
	if limited(player) then return end
	if not Admins[player.UserId] then return end
	if typeof(target) == "Instance" and target:IsA("Player") then
		target:Kick()
	end
end)

-- A client string picks the class.
R.Make.OnServerEvent:Connect(function(player, className)
	if limited(player) then return end
	if typeof(className) ~= "string" then return end
	local x = Instance.new(className) --@expect RL004
	x.Parent = workspace
end)

-- A fixed set of classes is fine.
local Allowed = { Part = true, WedgePart = true }
R.MakeChecked.OnServerEvent:Connect(function(player, className)
	if limited(player) then return end
	if typeof(className) ~= "string" or not Allowed[className] then return end
	local x = Instance.new(className)
	x.Parent = workspace
end)

-- Relay to everyone without a limiter.
R.Say.OnServerEvent:Connect(function(player, msg) --@expect RL005
	if typeof(msg) ~= "string" then return end
	R.Say:FireAllClients(player, msg)
end)

-- Iterating `data or {}` is still iterating client data.
R.Bulk.OnServerEvent:Connect(function(player, data)
	if limited(player) then return end
	for _, x in data or {} do --@expect RL001
		print(x)
	end
end)

-- A name comparison with a client string is not ownership.
R.Drop.OnServerEvent:Connect(function(player, tool, name)
	if limited(player) then return end
	if typeof(tool) ~= "Instance" or typeof(name) ~= "string" then return end
	if tool.Name ~= name then return end
	tool:Destroy() --@expect RL003
end)

-- Comparing against the sender's character is not a hit check.
R.Smite.OnServerEvent:Connect(function(player, hum)
	if limited(player) then return end
	if typeof(hum) ~= "Instance" then return end
	if hum.Parent == player.Character then return end
	hum:TakeDamage(100) --@expect RL003
end)

-- A negative quantity turns the purchase into income.
R.Buy.OnServerEvent:Connect(function(player, itemId, qty)
	if limited(player) then return end
	if typeof(qty) ~= "number" or qty ~= qty then return end
	local cost = Items[itemId].Price * qty
	player.leaderstats.Cash.Value -= cost --@expect RL004
end)

-- A whole-number quantity inside a range is fine.
R.BuyChecked.OnServerEvent:Connect(function(player, itemId, qty)
	if limited(player) then return end
	if typeof(qty) ~= "number" or qty ~= qty or qty % 1 ~= 0 or qty < 1 or qty > 99 then return end
	if not Items[itemId] then return end
	player.leaderstats.Cash.Value -= Items[itemId].Price * qty
end)

-- Prompting a purchase with a client id only shows the client a dialog.
R.Prompt.OnServerEvent:Connect(function(player, id)
	if limited(player) then return end
	if typeof(id) ~= "number" then return end
	Market:PromptProductPurchase(player, id)
end)
