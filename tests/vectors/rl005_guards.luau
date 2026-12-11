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
	local flag = Instance.new("Model")
	flag.Name = "Buff"
	flag.Parent = player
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

-- Look-alikes found in review (all reported by 0.4.1, missed by 0.5.0).

-- 15. Inverted admin exit: admins leave, every other player runs the work.
Remotes.Dev4.OnServerEvent:Connect(function(player)
	if isAdmin(player) then
		return
	end
	local p = Instance.new("Part")
	p.Parent = workspace
end)

-- 16. FindFirstChild for a name the handler never creates: finding.
Remotes.Buff5.OnServerEvent:Connect(function(player)
	if not workspace:FindFirstChild("NeverExists") then
		local p = Instance.new("Part")
		p.Parent = workspace
	end
end)

-- 17. The guarded name is never created, so the loop runs on every call.
Remotes.Buff6.OnServerEvent:Connect(function(player)
	if not player:FindFirstChild("Buff") then
		for i = 1, 1000 do
			Instance.new("Part").Parent = workspace
		end
	end
end)

-- 18. FindFirstChildOfClass with an Instance of that class parented there.
Remotes.Shield.OnServerEvent:Connect(function(player)
	local character = player.Character
	if character and not character:FindFirstChildOfClass("ForceField") then
		Instance.new("ForceField", character)
	end
end)

-- 19. Per-player cap whose count is never written back: finding.
Remotes.Place5.OnServerEvent:Connect(function(player)
	local placed = player:GetAttribute("Placed") or 0
	if placed < MAX_PARTS then
		Instance.new("Part").Parent = workspace
	end
end)

-- 20. MaxHealth is not a cap on the handler's work: finding.
Remotes.Boom.OnServerEvent:Connect(function(player)
	local hum = player.Character.Humanoid
	if hum.Health < hum.MaxHealth then
		Instance.new("Explosion").Parent = workspace
	end
end)

-- 21. A call is not a limit name (`math.max`): finding.
Remotes.Place6.OnServerEvent:Connect(function(player)
	local n = player:GetAttribute("N") or 0
	if n < math.max(1, 0) + 1e9 then
		player:SetAttribute("N", n + 1)
		Instance.new("Part").Parent = workspace
	end
end)

-- 22. Per-player cap with an incremented counter.
local Profiles = {}
Remotes.Place7.OnServerEvent:Connect(function(player)
	local profile = Profiles[player]
	if profile.Placed >= MAX_PARTS then
		return
	end
	profile.Placed += 1
	Instance.new("Part").Parent = workspace
end)

-- 22b. The same counter without the increment: finding.
Remotes.Place8.OnServerEvent:Connect(function(player)
	local profile = Profiles[player]
	if profile.Placed >= MAX_PARTS then
		return
	end
	Instance.new("Part").Parent = workspace
end)

-- 23. One-shot flag reset by another remote: a client alternates Start and
-- Stop without limit: finding on Start4.
local running2 = false
Remotes.Start4.OnServerEvent:Connect(function(player)
	if not running2 then
		running2 = true
		DataStore:SetAsync("round", os.date())
	end
end)
Remotes.Stop4.OnServerEvent:Connect(function(player)
	running2 = false
end)

-- 24. Flag set after a yielding call: events queued during SetAsync still
-- see it unset: finding.
local done = false
Remotes.Start5.OnServerEvent:Connect(function(player)
	if not done then
		DataStore:SetAsync("round", os.date())
		done = true
	end
end)

-- 25. Early-exit form of 24: finding.
local done2 = false
Remotes.Start6.OnServerEvent:Connect(function(player)
	if done2 then
		return
	end
	DataStore:SetAsync("round", os.date())
	done2 = true
	DataStore:SetAsync("round2", os.date())
end)
