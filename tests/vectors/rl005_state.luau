-- RL005: `Health` changes and `.Value` increments are state-changing even
-- when no client argument reaches them (docs/rules/RL005.md). Fixed in
-- 0.6.2: before, these were only counted when the right-hand side contained
-- a client argument, so a free-currency remote had no finding at all.

-- Fixed reward, compound increment: RL005.
Remotes.Claim.OnServerEvent:Connect(function(player)
	player.leaderstats.Coins.Value += 1000
end)

-- Fixed reward, spelled out: RL005.
Remotes.Claim2.OnServerEvent:Connect(function(player)
	local coins = player.leaderstats.Coins
	coins.Value = coins.Value + 1000
end)

-- Heal to full on every call: RL005.
Remotes.Heal.OnServerEvent:Connect(function(player)
	local h = player.Character.Humanoid
	h.Health = h.MaxHealth
end)

-- Struct field (ByteNet/Blink style `data.amount`): field flow is not tracked
-- for RL004, but the increment is still state-changing: RL005.
Remotes.Give.OnServerEvent:Connect(function(player, data)
	if typeof(data) ~= "table" then
		return
	end
	player.leaderstats.Coins.Value += data.amount
end)

-- Setting a value (not an increment) is idempotent: no RL005.
Remotes.SetTeam.OnServerEvent:Connect(function(player)
	player.leaderstats.Team.Value = "Red"
end)

-- Rate-limited increment: no RL005.
local lastClaim = {}
Remotes.Claim3.OnServerEvent:Connect(function(player)
	local now = os.clock()
	if lastClaim[player] and now - lastClaim[player] < 60 then
		return
	end
	lastClaim[player] = now
	player.leaderstats.Coins.Value += 100
end)

-- One-shot flag guarding the reward: no RL005.
local claimed = false
Remotes.Claim4.OnServerEvent:Connect(function(player)
	if not claimed then
		claimed = true
		player.leaderstats.Coins.Value += 100
	end
end)

-- Lowering the sender's own health (a reset button) is like `:TakeDamage()`
-- on the sender: no RL005.
Remotes.Reset.OnServerEvent:Connect(function(player)
	player.Character.Humanoid.Health = 0
end)
