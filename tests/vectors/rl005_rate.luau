-- RL005: costly handlers without a rate limit.
local HttpService = game:GetService("HttpService")

Remotes.Spawn.OnServerEvent:Connect(function(player)
	local part = Instance.new("Part") -- handler line gets RL005
	part.Parent = workspace
end)

Remotes.Report.OnServerEvent:Connect(function(player)
	HttpService:PostAsync("https://example.invalid/report", "x")
end)

-- Debounce / time based limits: no findings.
local lastFire = {}
Remotes.Spawn2.OnServerEvent:Connect(function(player)
	local now = os.clock()
	if lastFire[player] and now - lastFire[player] < 1 then
		return
	end
	lastFire[player] = now
	Instance.new("Part").Parent = workspace
end)

local cooldowns = {}
Remotes.Spawn3.OnServerEvent:Connect(function(player)
	if cooldowns[player] then
		return
	end
	cooldowns[player] = true
	Instance.new("Part").Parent = workspace
end)

-- Cheap handler: no RL005.
Remotes.Chat.OnServerEvent:Connect(function(player)
	print(player.Name)
end)

-- Damage to the sender itself is not an abuse vector: no RL005.
Remotes.HitByLava.OnServerEvent:Connect(function(player)
	player.Character.Humanoid:TakeDamage(10)
end)

-- Per-player state written by the handler counts as a debounce: no RL005.
local sentFeedback = {}
Remotes.Feedback.OnServerEvent:Connect(function(player)
	if sentFeedback[player] then
		return
	end
	sentFeedback[player] = true
	HttpService:PostAsync("https://example.invalid/feedback", "x")
end)
