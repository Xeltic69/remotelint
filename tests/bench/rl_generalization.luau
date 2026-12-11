-- Patterns from the held-out check of 0.7.0 (code never used for tuning),
-- each rewritten as a minimal self-written reproduction.
local HttpService = game:GetService("HttpService")
local R = game.ReplicatedStorage.Remotes

-- Scope: a server-made `key` in one branch is not the client vararg `key`
-- of a sibling branch.
local activeKeys = {}
R.Keys.OnServerInvoke = function(player, request, ...)
	if request == "GetKey" then
		local key = HttpService:GenerateGUID(false)
		activeKeys[key] = { Player = player }
		return key
	elseif request == "ClearKey" then
		local key = ...
		if typeof(key) ~= "string" then return end
		local data = activeKeys[key]
		if data and data.Player == player then activeKeys[key] = nil end
	end
end

-- The vararg `key` itself is still checked inside its own branch.
R.Keys2.OnServerInvoke = function(player, request, ...)
	if request == "GetKey" then
		local key = HttpService:GenerateGUID(false)
		return key
	elseif request == "ClearKey" then
		local key = ...
		activeKeys[key] = nil --@expect RL001
	end
end

-- RL002: `x % 1 ~= 0` rejects NaN and infinity (both give NaN).
local Slots = {}
R.Slot.OnServerEvent:Connect(function(player, slot)
	if typeof(slot) ~= "number" or slot % 1 ~= 0 or slot < 1 or slot > 5 then return end
	Slots[player] = slot
end)

-- RL005: a timestamp table that is compared but never written limits nothing.
local last = {}
R.Spawn.OnServerEvent:Connect(function(player) --@expect RL005
	if last[player] and os.clock() - last[player] < 1 then return end
	game.ServerStorage.BigModel:Clone().Parent = workspace
end)

-- The same check with the timestamp written: a rate limit.
local lastSpawn = {}
R.Spawn2.OnServerEvent:Connect(function(player)
	local now = os.clock()
	if lastSpawn[player] and now - lastSpawn[player] < 1 then return end
	lastSpawn[player] = now
	game.ServerStorage.BigModel:Clone().Parent = workspace
end)

-- RL005: a debounce in one branch does not limit a sibling branch.
local debounce = {}
R.Parts.OnServerInvoke = function(player, request) --@expect RL005
	if request == "delete" then
		if debounce[player] then return end
		debounce[player] = true
		task.wait(0.5)
		debounce[player] = nil
	elseif request == "clone" then
		game.ServerStorage.Crate:Clone().Parent = workspace
	end
end

-- RL005: work bounded by state. Items consumed by the first call.
R.DropTools.OnServerEvent:Connect(function(player)
	local char = player.Character
	if not char then return end
	for _, tool in char:GetChildren() do
		local handle = tool:FindFirstChild("Handle")
		if handle then
			handle:Clone().Parent = workspace
			tool:Destroy()
		end
	end
end)

-- Copies of templates that stay in place: not bounded.
R.CopyAll.OnServerEvent:Connect(function(player) --@expect RL005
	for _, template in workspace.Templates:GetChildren() do
		local c = template:Clone()
		c.Parent = workspace
	end
end)

-- Respawn only while the player has no character: bounded.
R.Respawn.OnServerEvent:Connect(function(player)
	if not player.Character then
		player:LoadCharacter()
	end
end)
R.Respawn2.OnServerEvent:Connect(function(player)
	if player.Character then return end
	player:LoadCharacter()
end)

-- Respawn only while the player has a character: any number of times.
R.Respawn3.OnServerEvent:Connect(function(player) --@expect RL005
	if not player.Character then return end
	player:LoadCharacter()
end)

-- A drop that needs a stock the drop itself spends: bounded.
local Stock = {}
R.DropAmmo.OnServerEvent:Connect(function(player)
	local entry = Stock[player]
	if not entry then return end
	if (entry.Ammo or 0) < 10 then return end
	game.ServerStorage.AmmoBox:Clone().Parent = workspace
	entry.Ammo = 0
end)

-- The stock is checked but never spent: not bounded.
R.DropAmmo2.OnServerEvent:Connect(function(player) --@expect RL005
	local entry = Stock[player]
	if not entry then return end
	if (entry.Ammo or 0) < 10 then return end
	game.ServerStorage.AmmoBox:Clone().Parent = workspace
end)

-- RL004: a client number as a loop bound hangs the server, also through
-- a helper and `math.min(r, ...)` over the same value.
local function tilesAround(center, radius)
	local out = {}
	for q = -radius, radius do --@expect RL004
		for r = math.max(-radius, -q - radius), math.min(radius, -q + radius) do
			table.insert(out, center + Vector3.new(q, 0, r))
		end
	end
	return out
end
R.Tiles.OnServerInvoke = function(player, center, radius)
	if typeof(center) ~= "Vector3" or typeof(radius) ~= "number" then return end
	if radius ~= radius then return end
	return tilesAround(center, radius)
end

-- With an upper limit: fine.
R.Tiles2.OnServerInvoke = function(player, center, radius)
	if typeof(center) ~= "Vector3" or typeof(radius) ~= "number" then return end
	if radius ~= radius or radius > 8 then return end
	return tilesAround(center, radius)
end
