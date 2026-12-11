-- tonumber alias carry-over: only facts about the source *value* carry over.
local R = game.ReplicatedStorage.Remotes

-- A length check bounds the string, not the number: "-9999" passes. RL004 on n.
R.LengthCheck.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "string" or #amount > 5 then return end
	local n = tonumber(amount)
	if not n then return end
	player.leaderstats.Coins.Value -= n
end)

-- t.string passes "nan", "1e999" and "-1e9". RL002 and RL004 on n.
R.StringValidator.OnServerEvent:Connect(function(player, amount)
	if not t.string(amount) then return end
	local n = tonumber(amount)
	if not n then return end
	player.leaderstats.Coins.Value -= n
end)

-- A number with a value bound and a NaN check: nothing to report.
R.ValueBound.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "number" or amount ~= amount or amount < 1 or amount > 5 then return end
	local n = tonumber(amount)
	if not n then return end
	player.leaderstats.Coins.Value -= n
end)

-- Base 16 parses digits only (never NaN/inf): RL004 but no RL002 on n.
R.HexBase.OnServerEvent:Connect(function(player, amount)
	local n = tonumber(amount, 16)
	if not n then return end
	player.leaderstats.Coins.Value -= n
end)

-- `n` outside the block is another variable: nothing reported on it (RL005
-- for the unlimited `-=` change, since 0.6.2).
R.OutOfScope.OnServerEvent:Connect(function(player, amount)
	if amount then local n = tonumber(amount) end
	player.leaderstats.Coins.Value -= n
end)
