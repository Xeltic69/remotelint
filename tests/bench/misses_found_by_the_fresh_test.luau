-- Shapes an independent test of 0.8.0 found missed or wrongly reported, as
-- minimal reproductions (own code): registration by string, decoders,
-- a kick without return, client-chosen member names, checker objects and
-- membership loops.
local R = game.ReplicatedStorage.Remotes
local Saved = {}
local Recipes = { sword = { { "wood" } } }

-- Registration by a string: `net:create(name, class, member, fn)`.
network:create("donate", "RemoteFunction", "OnServerInvoke", function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" then return end
	player.leaderstats.Coins.Value += amount --@expect RL004:error RL002
end)

-- A Bindable never leaves the server.
network:create("local", "BindableEvent", "OnServerEvent", function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- A value that went through a decoder is still the client's.
R.Buy.OnServerEvent:Connect(function(player, blob)
	if Cooldown.active(player) then return end
	if typeof(blob) ~= "string" then return end
	local decoded = msgpack.decode(blob)
	player.leaderstats.Coins.Value -= decoded.Amount --@expect RL004
end)

-- A kick that does not stop the handler.
R.Title.OnServerEvent:Connect(function(player, title)
	if Cooldown.active(player) then return end
	if typeof(title) ~= "string" then return end
	local data = Saved[player]
	if not table.find(data.Owned, title) then
		player:Kick("no") --@expect RL003
	end
	data.Tag = title
end)

-- The same with a return is fine.
R.Title2.OnServerEvent:Connect(function(player, title)
	if Cooldown.active(player) then return end
	if typeof(title) ~= "string" then return end
	local data = Saved[player]
	if not table.find(data.Owned, title) then
		player:Kick("no")
		return
	end
	data.Tag = title
end)

-- The client picks the method that is called.
R.Call.OnServerEvent:Connect(function(player, name, ...)
	if Cooldown.active(player) then return end
	if typeof(name) ~= "string" then return end
	Service[name](Service, player, ...) --@expect RL004
end)

R.Call2.OnServerEvent:Connect(function(player, name, ...)
	if Cooldown.active(player) then return end
	if typeof(name) ~= "string" then return end
	if not Allowed[name] then return end
	Service[name](Service, player, ...)
end)

-- A checker object built by a type library validates what it asserts.
local TARGET = t.interface({ id = t.number })
R.Target.OnServerEvent:Connect(function(player, target)
	if Cooldown.active(player) then return end
	TARGET:assert(target)
	Saved[target.id] = player
end)

-- A loop over a server list that must match before the write.
R.Craft.OnServerEvent:Connect(function(player, item)
	if Cooldown.active(player) then return end
	local found = false
	for _, v in pairs(Recipes.sword) do
		if v[1] == item then
			found = true
		end
	end
	if found == false then
		return
	end
	Saved[player] = item
end)
