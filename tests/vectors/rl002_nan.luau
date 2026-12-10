-- RL002: number type-checked but NaN/inf not rejected.
Remotes.Withdraw.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "number" then
		return
	end
	if amount <= 0 or amount > 1000 then -- expect RL002 (amount)
		return
	end
	Bank.withdraw(player, amount)
end)

Remotes.Deposit.OnServerEvent:Connect(function(player, amount)
	local n = tonumber(amount)
	print(amount * 2) -- expect RL002 (amount, tonumber without finite check)
end)

-- Finite checks: no findings.
Remotes.Safe1.OnServerEvent:Connect(function(player, amount)
	if type(amount) ~= "number" or amount ~= amount then
		return
	end
	print(amount + 1)
end)

Remotes.Safe2.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "number" or not math.isfinite(amount) then
		return
	end
	print(amount + 1)
end)

Remotes.Safe3.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= "number" or math.abs(amount) == math.huge or amount ~= amount then
		return
	end
	print(amount + 1)
end)
