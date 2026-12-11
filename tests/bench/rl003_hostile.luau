-- RL003: hostile actions on a client-chosen target need a distance or hit
-- check; ownership needs a sender-derived side.
local Players = game:GetService("Players")
local R = game.ReplicatedStorage.Remotes

-- M5 (p08): distance-checked damage: fine.
R.Hit1.OnServerEvent:Connect(function(player, hum)
	if Cooldown.active(player) then return end
	if typeof(hum) ~= "Instance" or not hum:IsA("Humanoid") then return end
	local root = player.Character and player.Character:FindFirstChild("HumanoidRootPart")
	local troot = hum.Parent:FindFirstChild("HumanoidRootPart")
	if not root or not troot or (root.Position - troot.Position).Magnitude > 10 then return end
	hum:TakeDamage(20) --@known-fp RL003
end)

-- M6 (p09): excluding the sender's own character is no hit check.
R.Hit2.OnServerEvent:Connect(function(player, hum)
	if Cooldown.active(player) then return end
	if typeof(hum) ~= "Instance" or not hum:IsA("Humanoid") then return end
	if hum.Parent == player.Character then return end
	hum:TakeDamage(20) --@known-miss RL003
end)

-- M6 (r02): a team check is no hit check either.
R.Hit3.OnServerEvent:Connect(function(player, hum)
	if Cooldown.active(player) then return end
	if typeof(hum) ~= "Instance" or not hum:IsA("Humanoid") then return end
	local tp = Players:GetPlayerFromCharacter(hum.Parent)
	if tp and tp.Team == player.Team then return end
	hum:TakeDamage(20) --@known-miss RL003
end)

-- Any NPC in the folder, from anywhere (kill aura).
R.Hit4.OnServerEvent:Connect(function(player, hum)
	if Cooldown.active(player) then return end
	if typeof(hum) ~= "Instance" or not hum:IsDescendantOf(workspace.Enemies) then return end
	hum:TakeDamage(10) --@known-miss RL003
end)

-- q05: kill any player.
R.Slay.OnServerEvent:Connect(function(player, target)
	if Cooldown.active(player) then return end
	if typeof(target) ~= "Instance" or not target:IsA("Player") then return end
	target.Character.Humanoid.Health = 0 --@expect RL003
end)

-- M10 (p10): two client values compared prove nothing.
R.Drop.OnServerEvent:Connect(function(player, tool, name)
	if tool.Name ~= name then return end
	tool:Destroy() --@known-miss RL003
end)

-- p21: owner attribute compared with the sender: fine.
R.Paint.OnServerEvent:Connect(function(player, part, color)
	if typeof(part) ~= "Instance" or not part:IsA("BasePart") then return end
	if part:GetAttribute("Owner") ~= player.UserId then return end
	if typeof(color) ~= "Color3" then return end
	part.Color = color
end)

-- r08: limited to a server folder: fine for a non-hostile change.
R.Open.OnServerEvent:Connect(function(player, door)
	if typeof(door) ~= "Instance" or not door:IsDescendantOf(workspace.Doors) then return end
	door:Destroy()
end)

-- The sender's own tool: fine.
R.Unequip.OnServerEvent:Connect(function(player, tool)
	if typeof(tool) ~= "Instance" or tool.Parent ~= player.Character then return end
	tool.Parent = player.Backpack
end)
