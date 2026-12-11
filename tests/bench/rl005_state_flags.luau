-- RL005: state flags that bound the work (real-world false positives,
-- cluster 1) and look-alikes that do not.
local R = game.ReplicatedStorage.Remotes

-- A constant reward with no limit at all.
R.Claim.OnServerEvent:Connect(function(player) --@expect RL005
	player.leaderstats.Coins.Value += 1
end)

-- 1a. Per-player attribute flag, set after a membership check: bounded.
R.StartRange.OnServerEvent:Connect(function(player, range) --@known-fp RL005
	if player:GetAttribute("ActiveRange") then return end
	if table.find(player:GetAttribute("Unlocked") or {}, range) == nil then return end
	player:SetAttribute("ActiveRange", range)
	local folder = Instance.new("Folder")
	folder.Parent = workspace
end)

-- 1a through an attribute helper module: bounded.
R.StartRange2.OnServerEvent:Connect(function(player, range) --@known-fp RL005
	if AttributeUtils.GetAttribute(player, "ActiveRange") then
		warn("already in a range")
		return
	end
	AttributeUtils.SetAttribute(player, "ActiveRange", range)
	Instance.new("Folder").Parent = workspace
end)

-- The attribute is checked but never set: not bounded.
R.StartRange3.OnServerEvent:Connect(function(player) --@expect RL005
	if player:GetAttribute("ActiveRange") then return end
	Instance.new("Folder").Parent = workspace
end)

-- 1b. Per-object `.Value` flag: each object is collected once.
R.Collect.OnServerEvent:Connect(function(player, name) --@known-fp RL005
	if type(name) ~= "string" then return end
	local item = workspace.Collect:FindFirstChild(name)
	if not item or item.Collected.Value then return end
	item.Collected.Value = true
	player.leaderstats.Water.Value += 1
end)

-- 1b through a local copy, set through the same lookup and reset after a
-- wait (a per-object cooldown): bounded.
R.Collect2.OnServerEvent:Connect(function(player, name) --@known-fp RL005
	if type(name) ~= "string" then return end
	local item = workspace.Collect:FindFirstChild(name)
	if not item then return end
	local collected = item.Collected.Value
	if collected then return end
	workspace.Collect:FindFirstChild(name).Collected.Value = true
	player.leaderstats.Water.Value += 1
	task.wait(20)
	workspace.Collect:FindFirstChild(name).Collected.Value = false
end)

-- Flag reset right after the work (a re-entrancy toggle, not a limit).
R.Collect3.OnServerEvent:Connect(function(player, name) --@expect RL005
	if type(name) ~= "string" then return end
	local item = workspace.Collect:FindFirstChild(name)
	if not item or item.Busy.Value then return end
	item.Busy.Value = true
	player.leaderstats.Water.Value += 1
	item.Busy.Value = false
end)

-- A flag on a table created by the handler is fresh on every call.
R.Collect4.OnServerEvent:Connect(function(player) --@expect RL005
	local state = {}
	if state.done then return end
	state.done = true
	player.leaderstats.Water.Value += 1
end)

-- Flag set after a yielding call: events queued meanwhile still pass.
R.Collect5.OnServerEvent:Connect(function(player, name) --@expect RL005
	if type(name) ~= "string" then return end
	local item = workspace.Collect:FindFirstChild(name)
	if not item or item.Collected.Value then return end
	task.wait(1)
	item.Collected.Value = true
	player.leaderstats.Water.Value += 1
end)

-- 1c. "Already a member" check, then the sender is inserted: bounded.
R.JoinLobby.OnServerInvoke = function(player, unique) --@known-fp RL005
	local lobby = findLobbyByUnique(unique)
	if not lobby or #lobby.Players == 4 or getPlayerLobby(player) then return end
	table.insert(lobby.Players, player)
	local v = Instance.new("ObjectValue")
	v.Parent = lobby.Folder
end

-- A membership check without inserting the sender bounds nothing.
R.JoinLobby2.OnServerInvoke = function(player, unique) --@expect RL005
	if getPlayerLobby(player) then return end
	local v = Instance.new("ObjectValue")
	v.Parent = workspace
end

-- One-shot persistent flag on a failure path (nested branch).
R.CreateLobby.OnServerInvoke = function(player, info) --@known-fp RL005
	local ok = validateLobby(info)
	if not ok then
		local fails = Data.GetPlayerData(player, "Fails")
		if not fails.CreateLobby then
			local old = typeof(info) == "number"
			fails.CreateLobby = old and 1 or 2
			HttpService:PostAsync(URL, "hacked lobby")
		end
		return
	end
end

-- State object `:get()` flag, then `:set(true)`: each target once.
R.Kill.OnServerEvent:Connect(function(player, target) --@known-fp RL005
	if typeof(target) ~= "Instance" or not target:IsA("Player") or target == player then return end
	local victim = States[target]
	if victim.beingKilled:get() then return end
	victim.beingKilled:set(true)
	player.leaderstats.Kills.Value += 1
end)

-- M14: a time call that is only logged is no rate limit.
R.Spawn.OnServerEvent:Connect(function(player) --@known-miss RL005
	print("spawn at", os.clock())
	Instance.new("Part").Parent = workspace
end)

-- A time stored per player is.
local last = {}
R.Claim2.OnServerEvent:Connect(function(player)
	local now = os.clock()
	if last[player] and now - last[player] < 60 then return end
	last[player] = now
	player.leaderstats.Coins.Value += 100
end)
