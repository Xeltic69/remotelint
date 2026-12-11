-- Handler forms, RL002 key-only uses and player-target actions.
local TeleportService = game:GetService("TeleportService")
local R = game.ReplicatedStorage.Remotes

-- Cluster D: the function-declaration form of OnServerInvoke.
local getgun = game.ReplicatedStorage.GetGun
function getgun.OnServerInvoke(p, gun) --@expect RL005
	local model = game.ServerStorage.GunModels[gun]:Clone()
	model.Parent = p.PlayerGui
	return model
end

-- Cluster 3: a number only used as a table key and inside comparisons.
-- RL005: `joined` is compared with the clock but never written, so the
-- reward can be claimed again on every call.
local Rewards = { [5] = 100, [10] = 250 }
local joined = {}
R.Streak.OnServerEvent:Connect(function(player, minutes) --@expect RL005
	if typeof(minutes) ~= "number" then return end
	local reward = Rewards[minutes]
	if typeof(reward) == "number" and os.time() - joined[player] >= minutes * 60 then
		player.leaderstats.Water.Value += reward
	end
end)

-- A number that reaches a stat still needs the NaN check (reported at its
-- first numeric use, where NaN passes the range check).
R.Nan.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount <= 0 then return end --@expect RL002
	player.leaderstats.Cash.Value -= amount
end)

-- M7 (p05, q06): kick any player.
R.AdminKick.OnServerEvent:Connect(function(player, target)
	target:Kick("bye") --@expect RL003
end)
R.AdminKick2.OnServerEvent:Connect(function(player, target)
	if typeof(target) ~= "Instance" or not target:IsA("Player") then return end
	target:Kick() --@expect RL003
end)

-- With an admin check: fine.
R.AdminKick3.OnServerEvent:Connect(function(player, target)
	if not isAdmin(player) then return end
	if typeof(target) ~= "Instance" or not target:IsA("Player") then return end
	target:Kick()
end)

-- Teleport another player.
R.Summon.OnServerEvent:Connect(function(player, target)
	if typeof(target) ~= "Instance" or not target:IsA("Player") then return end
	TeleportService:TeleportAsync(game.PlaceId, { target }) --@expect RL003
end)

-- Teleporting the sender: fine.
R.Travel.OnServerEvent:Connect(function(player, placeName)
	local id = Places[placeName]
	if not id then return end
	TeleportService:TeleportAsync(id, { player })
end)
