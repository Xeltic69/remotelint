-- tonumber aliases and select(...) varargs.
local Remotes = game:GetService("ReplicatedStorage").Remotes

-- RL002: `n` is tonumber(amount); tonumber("nan") is NaN.
Remotes.Pay.OnServerEvent:Connect(function(player, amount)
	local n = tonumber(amount)
	if not n or n <= 0 then
		return
	end
	player.leaderstats.Coins.Value -= n
end)

-- NaN-checked alias with default: no RL002. RL004: the clamp still allows 0.
Remotes.Tip.OnServerEvent:Connect(function(player, amount)
	local n = tonumber(amount) or 0
	if n ~= n then
		return
	end
	n = math.clamp(n, 0, 100)
	player.leaderstats.Coins.Value -= n
end)

-- select(2, ...) skips the sender: `slot` is ...[1], `count` ...[2].
Remotes.Drop.OnServerEvent:Connect(function(...)
	local player = select(1, ...)
	local slot, count = select(2, ...)
	print(slot.Name, count + 1)
end)

-- An alias of a non-argument is ignored.
Remotes.Ping.OnServerEvent:Connect(function(player)
	local t = tonumber("5")
	print(t + 1)
end)
