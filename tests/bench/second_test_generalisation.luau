-- Shapes a second independent test of 0.8.0 found wrongly reported or not
-- found, as minimal reproductions (own code): integer idioms that reject
-- NaN, membership through table.find, checks inside a loop over a literal
-- list of arguments, and handlers registered by a wrapper that takes the
-- remote's name.
local R = game.ReplicatedStorage.Remotes
local Net = require(game.ReplicatedStorage.Net)
local Saved = {}
local LIST = { "a", "b" }

-- `x ~= math.floor(x)` rejects NaN like `x ~= x`.
R.FloorIdiom.OnServerEvent:Connect(function(player, value)
	if Cooldown.active(player) then return end
	if typeof(value) ~= "number" then return end
	if value ~= math.floor(value) then return end
	Saved[player] = value * 2
end)

R.FloorIdiomAccept.OnServerEvent:Connect(function(player, value)
	if Cooldown.active(player) then return end
	if typeof(value) ~= "number" then return end
	if value == math.floor(value) then
		Saved[player] = value * 2
	end
end)

-- `x % k ~= 0` rejects NaN and infinity for any literal k.
R.ModuloIdiom.OnServerEvent:Connect(function(player, value)
	if Cooldown.active(player) then return end
	if typeof(value) ~= "number" then return end
	if value % 2 ~= 0 then return end
	Saved[player] = value * 2
end)

-- Control: the type check alone does not reject NaN.
R.NoNanCheck.OnServerEvent:Connect(function(player, value)
	if Cooldown.active(player) then return end
	if typeof(value) ~= "number" then return end
	Saved[player] = value * 2 --@expect RL002
end)

-- The whole guard condition runs before the block, so a use earlier in it
-- is covered by the NaN check later in it.
R.OrderedModulo.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" then return end
	if amount < 1 or amount % 1 ~= 0 then return end
	Saved[player] = amount * 2
end)

-- A range that has to hold for the branch to run accepts no NaN.
R.AcceptRange.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" then return end
	if amount >= 1 and amount <= 10 then
		Saved[player] = amount * 2
	end
end)

-- Control: the rejecting form of a range lets NaN through.
R.RejectRange.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" then return end
	if amount < 1 or amount > 10 then return end --@expect RL002
	Saved[player] = amount * 2
end)

-- Membership in a server list with table.find.
R.FindGuard.OnServerEvent:Connect(function(player, key)
	if Cooldown.active(player) then return end
	if not table.find(LIST, key) then return end
	Saved[player] = key
end)

R.FindAccept.OnServerEvent:Connect(function(player, key)
	if Cooldown.active(player) then return end
	if table.find(LIST, key) then
		Saved[player] = key
	end
end)

R.FindNil.OnServerEvent:Connect(function(player, key)
	if Cooldown.active(player) then return end
	if table.find(LIST, key) == nil then return end
	Saved[player] = key
end)

R.FindLocal.OnServerEvent:Connect(function(player, key)
	if Cooldown.active(player) then return end
	local index = table.find(LIST, key)
	if not index then return end
	Saved[player] = key
end)

-- Control: no membership check.
R.NoMembership.OnServerEvent:Connect(function(player, key)
	if Cooldown.active(player) then return end
	Saved[player] = key --@expect RL001
end)

-- A guard that returns inside a loop over the list of arguments has checked
-- every one of them.
R.ListLoop.OnServerEvent:Connect(function(player, first, second)
	if Cooldown.active(player) then return end
	for _, name in { first, second } do
		if typeof(name) ~= "string" then return end
	end
	Saved[player] = first .. second
end)

-- Control: `continue` skips the element instead of rejecting the call.
R.ListLoopSkip.OnServerEvent:Connect(function(player, first, second)
	if Cooldown.active(player) then return end
	for _, name in { first, second } do
		if typeof(name) ~= "string" then continue end
	end
	Saved[player] = first .. second --@expect RL001
end)

-- Handlers registered by a wrapper `Net.onServerInvoke("Name", fn)`.
Net.onServerInvoke("Rename", function(player, title)
	Saved[player] = title --@expect RL001
	return true
end)
