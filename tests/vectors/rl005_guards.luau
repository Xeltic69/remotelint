-- RL005: guards that bound how often costly work can run (no finding), and
-- look-alikes that do not (finding on the handler line).
local DataStore = game:GetService("DataStoreService"):GetDataStore("x")
local Stats = { Turret = { Max = 2 } }
local MAX_PARTS = 25
local parts = {}

-- 1. Idempotent creation: the Instance is created once per player.
Remotes.Buff.OnServerEvent:Connect(function(player)
	if not player:FindFirstChild("Buff") then
		local flag = Instance.new("Model")
		flag.Name = "Buff"
		flag.Parent = player
	end
end)

-- 2. Early-exit form of 1.
Remotes.Buff2.OnServerEvent:Connect(function(player)
	if player:FindFirstChild("Buff") then
		return
	end
	Instance.new("Model").Parent = player
end)

-- 3. FindFirstChild guard with a client-chosen name: finding.
Remotes.Buff3.OnServerEvent:Connect(function(player, name)
	if not player:FindFirstChild(name) then
		local flag = Instance.new("Model")
		flag.Name = name
		flag.Parent = player
	end
end)

-- 4. FindFirstChild guards creation only, not DataStore writes: finding.
Remotes.Buff4.OnServerEvent:Connect(function(player)
	if not player:FindFirstChild("Buff") then
		DataStore:SetAsync(tostring(player.UserId), true)
	end
end)

-- 5. One-shot flag that is never reset: runs once.
local started = false
Remotes.Start.OnServerEvent:Connect(function(player)
	if not started then
		started = true
		DataStore:SetAsync("round", os.date())
	end
end)

-- 6. Flag reset in the handler (a re-entrancy toggle, not a limit): finding.
local running = false
Remotes.Start2.OnServerEvent:Connect(function(player)
	if not running then
		running = true
		Instance.new("Part").Parent = workspace
		running = false
	end
end)

-- 7. Costly work after the one-shot block runs on every call: finding.
local loaded = false
Remotes.Start3.OnServerEvent:Connect(function(player)
	if loaded == false then
		loaded = true
	end
	Instance.new("Folder").Parent = player
end)

-- 8. Per-player cap, the count derived from the sender.
Remotes.Place.OnServerInvoke = function(player, kind)
	local stats = Stats[kind]
	local placed = player:GetAttribute("Placed" .. kind) or 0
	if stats and placed < stats.Max then
		player:SetAttribute("Placed" .. kind, placed + 1)
		return Instance.new("Part")
	end
end

-- 9. Early-exit per-player cap.
Remotes.Place2.OnServerEvent:Connect(function(player)
	local mine = parts[player.UserId]
	if #mine >= MAX_PARTS then
		return
	end
	table.insert(mine, Instance.new("Part"))
end)

-- 10. Global cap shared by all players (one player can use it up): finding.
local active = {}
Remotes.Place3.OnServerEvent:Connect(function(player)
	if #active >= MAX_PARTS then
		return
	end
	table.insert(active, Instance.new("Part"))
end)

-- 11. Cap compared with a client value: finding.
Remotes.Place4.OnServerEvent:Connect(function(player, count)
	if count < MAX_PARTS then
		Instance.new("Part").Parent = workspace
	end
end)

-- 12. Admin/developer gate.
local function isDeveloper(p)
	return p.UserId == game.CreatorId
end
Remotes.Dev.OnServerEvent:Connect(function(player)
	if not isDeveloper(player) then
		return
	end
	Instance.new("Part").Parent = workspace
end)

-- 13. Creator gate, inline.
Remotes.Dev2.OnServerEvent:Connect(function(player)
	if player.UserId == game.CreatorId then
		DataStore:SetAsync("config", 1)
	end
end)

-- 14. Ownership of an object is not an admin gate: finding.
Remotes.Dev3.OnServerEvent:Connect(function(player, plot)
	if isOwner(player, plot) then
		Instance.new("Part").Parent = workspace
	end
end)
