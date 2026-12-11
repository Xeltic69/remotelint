-- RL004: client values followed through locals, fields of client tables,
-- loop variables, `{...}` and one level of same-file helpers.
local R = game.ReplicatedStorage.Remotes

-- q01 / M1: a field of a client table reaches currency.
R.Q01.OnServerEvent:Connect(function(player, data)
	if Cooldown.active(player) then return end
	if typeof(data) ~= "table" then return end
	player.leaderstats.Cash.Value += data.price --@known-miss RL004
end)

-- q03 / M2: through a local alias.
R.Q03.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	local a = amount
	player.leaderstats.Cash.Value += a --@known-miss RL004
end)

-- q04 / M2: through `{...}`.
R.Q04.OnServerEvent:Connect(function(player, ...)
	if Cooldown.active(player) then return end
	local args = {...}
	player.leaderstats.Cash.Value += args[1] --@known-miss RL004
end)

-- p03: through the loop variable over a client table.
R.P03.OnServerEvent:Connect(function(player, ids)
	if Cooldown.active(player) then return end
	if typeof(ids) ~= "table" then return end
	for _, id in ids do
		player.leaderstats.Cash.Value += id.price --@known-miss RL004
	end
end)

-- p16: a client field assigned to a stat.
R.P16.OnServerEvent:Connect(function(player, mode, data)
	if mode == "set" then
		player.leaderstats.Cash.Value = data.amount --@known-miss RL004 --@known-fp RL001
	end
end)

-- q07 / M2: one level of a same-file helper.
local function give(player, amount)
	player.leaderstats.Cash.Value += amount --@known-miss RL004
end
R.Q07.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	give(player, amount)
end)

-- The helper gets a server value: fine.
R.Q07b.OnServerEvent:Connect(function(player, id)
	if Cooldown.active(player) then return end
	local def = Items[id]
	if not def then return end
	give(player, def.Reward)
end)

-- Cluster 4: a normalised client direction times a fixed distance is bounded.
R.Dash.OnServerEvent:Connect(function(player, direction)
	if typeof(direction) ~= "Vector3" then return end
	direction = Vector3.new(direction.X, 0, direction.Z).Unit
	local root = player.Character.HumanoidRootPart
	local target = root.Position + direction * 20
	root.CFrame = CFrame.new(target, target + direction) --@known-fp RL004
end)

-- An unbounded client offset through a local still reaches the CFrame.
R.Move.OnServerEvent:Connect(function(player, offset)
	if typeof(offset) ~= "Vector3" then return end
	local root = player.Character.HumanoidRootPart
	local target = root.Position + offset
	root.CFrame = CFrame.new(target) --@known-miss RL004
end)

-- A property of a server Instance the client picked is a server value.
R.Sell.OnServerEvent:Connect(function(player, tool)
	if Cooldown.active(player) then return end
	if typeof(tool) ~= "Instance" or not tool:IsDescendantOf(player.Backpack) then return end
	player.leaderstats.Cash.Value += tool.Price.Value
	tool:Destroy()
end)

-- A lookup with a client key selects a server value.
R.Reward.OnServerEvent:Connect(function(player, id)
	if Cooldown.active(player) then return end
	local reward = Rewards[id]
	if not reward then return end
	player.leaderstats.Cash.Value += reward
end)
