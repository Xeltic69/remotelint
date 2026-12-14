-- Threat-pattern fixtures (own minimal shapes of common remote exploits).
-- Every handler carries a limiter, so a single defect is isolated.
local R = game.ReplicatedStorage.Remotes
local Players = game:GetService("Players")
local last = {}
local function limited(player, gap)
	local now = os.clock()
	if now - (last[player] or 0) < gap then return true end
	last[player] = now
	return false
end

-- A client-chosen character is damaged through a member found on it.
R.HitAlias.OnServerEvent:Connect(function(player, target)
	if limited(player, 0.2) then return end
	if typeof(target) ~= "Instance" then return end
	local hum = target:FindFirstChildOfClass("Humanoid")
	if hum then hum:TakeDamage(20) end --@expect RL003
end)

-- The same hit with a reach check is fine.
R.HitAliasChecked.OnServerEvent:Connect(function(player, target)
	if limited(player, 0.2) then return end
	if typeof(target) ~= "Instance" then return end
	local root = player.Character and player.Character:FindFirstChild("HumanoidRootPart")
	local theirs = target:FindFirstChild("HumanoidRootPart")
	if not root or not theirs then return end
	if (theirs.Position - root.Position).Magnitude > 12 then return end
	local hum = target:FindFirstChildOfClass("Humanoid")
	if hum then hum:TakeDamage(20) end
end)

-- A client value kept as player state, with no type check at all.
R.SetCooldown.OnServerEvent:Connect(function(player, cooldown)
	if limited(player, 0.2) then return end
	Profiles[player].Cooldown = cooldown --@expect RL001
end)

-- Checked first, the same store is fine.
R.SetCooldownChecked.OnServerEvent:Connect(function(player, cooldown)
	if limited(player, 0.2) then return end
	if typeof(cooldown) ~= "number" or cooldown ~= cooldown or cooldown < 1 or cooldown > 30 then return end
	Profiles[player].Cooldown = cooldown
end)

-- A transfer: the receiver is credited before the amount is checked.
R.GiftBad.OnServerEvent:Connect(function(player, targetId, amount)
	if limited(player, 0.2) then return end
	local target = Players:GetPlayerByUserId(targetId)
	if not target then return end
	target.leaderstats.Cash.Value += amount --@expect RL004:error
	player.leaderstats.Cash.Value -= amount --@expect RL004
end)

-- A transfer with both bounds, an integer amount and a balance check.
R.GiftGood.OnServerEvent:Connect(function(player, targetId, amount)
	if limited(player, 0.2) then return end
	if typeof(targetId) ~= "number" or typeof(amount) ~= "number" then return end
	if not math.isfinite(amount) or amount < 1 or amount > 10000 or amount % 1 ~= 0 then return end
	local target = Players:GetPlayerByUserId(targetId)
	if not target or target == player then return end
	local from = player.leaderstats.Cash
	if from.Value < amount then return end
	from.Value -= amount
	target.leaderstats.Cash.Value += amount
end)

-- A limiter behind a local helper with an unremarkable name.
local stamps = {}
local function allow(player)
	local now = os.clock()
	if now - (stamps[player] or 0) < 0.1 then return false end
	stamps[player] = now
	return true
end
R.ClickGood.OnServerEvent:Connect(function(player)
	if not allow(player) then return end
	Profiles[player].Clicks += 1
	player.leaderstats.Cash.Value += 1
end)

-- The same work without any limiter is reported.
R.ClickBad.OnServerEvent:Connect(function(player) --@expect RL005
	Profiles[player].Clicks += 1
	player.leaderstats.Cash.Value += 1
end)

-- A test remote that is only registered in Studio never runs live.
local RunService = game:GetService("RunService")
if RunService:IsStudio() then
	R.DebugCash.OnServerEvent:Connect(function(player, amount)
		if typeof(amount) == "number" and math.isfinite(amount) and amount > 0 and amount <= 1e6 then
			player.leaderstats.Cash.Value += amount
		end
	end)
end

-- Costly work in a helper that debounces itself with a flag stays silent;
-- the same helper without the flag is reported at the handler.
local ready = true
local function spawnBolt()
	if not ready then return end
	ready = false
	local b = Instance.new("Part")
	b.Parent = workspace
	task.delay(1, function() ready = true end)
end
R.BoltGood.OnServerEvent:Connect(function(player)
	spawnBolt()
end)

local function spawnRock()
	local b = Instance.new("Part")
	b.Parent = workspace
end
R.RockBad.OnServerEvent:Connect(function(player) --@expect RL005
	spawnRock()
end)
