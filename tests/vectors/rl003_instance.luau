-- RL003: client-supplied Instances modified without an ownership check.
Remotes.Drop.OnServerEvent:Connect(function(player, tool)
	if typeof(tool) ~= "Instance" or not tool:IsA("Tool") then
		return
	end
	tool.Parent = workspace -- expect RL003 (tool, assignment)
end)

Remotes.Delete.OnServerEvent:Connect(function(player, part)
	part:Destroy() -- expect RL003 (part, :Destroy)
end)

-- Ownership checks: no findings.
Remotes.DropOwned.OnServerEvent:Connect(function(player, tool)
	if typeof(tool) ~= "Instance" or not tool:IsDescendantOf(player.Backpack) then
		return
	end
	tool.Parent = workspace
end)

Remotes.DeleteOwned.OnServerEvent:Connect(function(player, part)
	if part:GetAttribute("Owner") ~= player.UserId then
		return
	end
	part:Destroy()
end)

Remotes.Hit.OnServerEvent:Connect(function(player, model)
	local target = Players:GetPlayerFromCharacter(model)
	if not target then
		return
	end
	model:SetAttribute("Tagged", true)
end)

-- Reading from a client Instance is not a modification: no RL003 (RL001 still applies).
Remotes.Inspect.OnServerEvent:Connect(function(player, part)
	if not part:IsA("BasePart") then
		return
	end
	print(part:GetAttribute("Price"))
end)
