-- RL004: client values reaching sensitive sinks.
local DataStoreService = game:GetService("DataStoreService")
local MarketplaceService = game:GetService("MarketplaceService")
local store = DataStoreService:GetDataStore("Saves")

Remotes.Damage.OnServerEvent:Connect(function(player, humanoid, damage)
	if typeof(damage) ~= "number" or damage ~= damage or damage > 50 then
		return
	end
	if not humanoid:IsDescendantOf(workspace.Enemies) then
		return
	end
	humanoid:TakeDamage(damage) -- expect RL004 (damage, always), RL003 (no range check)
end)

Remotes.Heal.OnServerEvent:Connect(function(player, hp)
	local hum = player.Character.Humanoid
	hum.Health = hp -- expect RL004 (hp, Health) + RL001 not (hp not directly used)
end)

Remotes.AddCoins.OnServerEvent:Connect(function(player, coins)
	player.leaderstats.Coins.Value += coins -- expect RL004 (increment) + RL001 (arithmetic)
end)

Remotes.Save.OnServerEvent:Connect(function(player, key, data)
	store:SetAsync(key, data) -- expect RL004 for key and data
end)

Remotes.Teleport.OnServerEvent:Connect(function(player, cf)
	player.Character:PivotTo(cf) -- expect RL004 (cf, :PivotTo)
end)

Remotes.Move.OnServerEvent:Connect(function(player, pos)
	local root = player.Character.HumanoidRootPart
	if (pos - root.Position).Magnitude > 20 then
		return
	end
	root.Position = pos -- bounded by distance check: no RL004 (RL001 for arithmetic)
end)

Remotes.Remove.OnServerEvent:Connect(function(player, name)
	workspace.Builds:FindFirstChild(name):Destroy() -- expect RL004 (name, Destroy)
end)

Remotes.Prompt.OnServerEvent:Connect(function(player, productId)
	MarketplaceService:PromptProductPurchase(player, productId) -- expect RL004 note
end)

Remotes.SetTeam.OnServerEvent:Connect(function(player, team)
	if team ~= "Red" and team ~= "Blue" then
		return
	end
	player.leaderstats.Team.Value = team -- membership-checked: no finding
end)

-- Lookups select a server-side value: no RL004.
Remotes.Follow.OnServerEvent:Connect(function(player, userId)
	local other = Players:GetPlayerByUserId(userId)
	player.Character:PivotTo(other.Character:GetPivot())
end)
