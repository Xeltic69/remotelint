-- Real problems remotelint does not detect yet (accepted gaps). Each one is
-- marked so that the benchmark notices when it starts being reported.
local R = game.ReplicatedStorage.Remotes

-- M11: a magnitude check does not reject a NaN vector.
R.Place.OnServerEvent:Connect(function(player, pos)
	if typeof(pos) ~= "Vector3" then return end
	local root = player.Character.HumanoidRootPart
	if (pos - root.Position).Magnitude > 20 then return end
	workspace.Marker.Position = pos --@known-miss RL002
end)

-- M12: relaying client data to every client.
R.Chat.OnServerEvent:Connect(function(player, msg)
	R.Chat:FireAllClients(player, msg) --@known-miss RL004
end)

-- M13: a client-chosen class name.
R.Make.OnServerEvent:Connect(function(player, className)
	if Cooldown.active(player) then return end
	if typeof(className) ~= "string" then return end
	local x = Instance.new(className) --@known-miss RL004
	x.Parent = workspace
end)

-- Cluster A: damage through a custom helper, no cooldown.
R.M1.OnServerEvent:Connect(function(player) --@known-miss RL005
	for _, c in combat.charactersNear(player.Character) do
		combat.util:damage(c, 5)
	end
end)

-- Cluster B: a client value stored into player state (reported by RL001
-- since 0.8.0: the raw value becomes server state, any type, any size).
R.AutoDelete.OnServerEvent:Connect(function(player, content)
	players[player].autoDelete = content --@expect RL001
end)
