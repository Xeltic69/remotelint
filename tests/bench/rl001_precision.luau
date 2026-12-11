-- RL001: what counts as a type check, and how serious a missing one is.
local R = game.ReplicatedStorage.Remotes
local t = require(game.ReplicatedStorage.Packages.t)

-- p01 / M9: `typeof` inside `print` checks nothing.
R.P01.OnServerEvent:Connect(function(player, slot, item)
	if Cooldown.active(player) then return end
	print("got", typeof(slot), tostring(item))
	inventory[slot] = item --@known-miss RL001
end)

-- p02 / M9: a check after the use comes too late.
R.P02.OnServerEvent:Connect(function(player, slot)
	if Cooldown.active(player) then return end
	inventory[slot] = true --@known-miss RL001
	if typeof(slot) ~= "number" then return end
end)

-- p24 / M9: the message argument of `assert` is not checked. RL004 reports
-- the line; RL001 is not repeated there.
R.P24.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	assert(player.Character, amount)
	player.leaderstats.Cash.Value -= amount --@known-miss RL004
end)

-- p11 / M9: `checkpointReached` is not a validator (`check` is not a word
-- of its own there).
R.P11.OnServerEvent:Connect(function(player, stage)
	checkpointReached(stage)
	player.leaderstats.Stage.Value = stage --@known-miss RL004
end)

-- Validator names still count.
R.V1.OnServerEvent:Connect(function(player, amount, other)
	if not checkAmount(amount) or not isValid(other) then return end
	inventory.count = amount + other.count
end)

-- Cluster E: `not typeof(x) == "table"` is always false.
R.Trade.OnServerEvent:Connect(function(player, itemIds)
	if Cooldown.active(player) then return end
	if not typeof(itemIds) == "table" then return end --@known-miss RL001
	for _, id in itemIds do
		print(id.Name)
	end
end)

-- Cluster F: an equality on one element does not check the argument.
R.VerifyHit.OnServerEvent:Connect(function(player, info)
	if ((info[1] - player.Character:GetPivot().Position).Magnitude) > 25 then return end --@known-miss RL001
	local hum = findHumanoid()
	if not hum and not hum == info[5] then return end
	print(hum.Health)
end)

-- M8: `t.tuple` on `...` checks the locals unpacked from it.
local check = t.tuple(t.string, t.integer)
R.M8.OnServerEvent:Connect(function(player, ...)
	if Cooldown.active(player) then return end
	if not check(...) then return end
	local name, n = ...
	inventory[name] = n + 1 --@known-fp RL001
end)

-- A wrong type only makes this handler throw: note.
R.Feedback.OnServerEvent:Connect(function(player, msg)
	if Cooldown.active(player) then return end
	print("feedback: " .. msg:lower()) --@expect RL001
end)

-- The value leaves the handler (passed on): warning.
R.Equip.OnServerEvent:Connect(function(player, data)
	if Cooldown.active(player) then return end
	equipItem(player, data.id) --@expect RL001:warning
end)

-- Arithmetic whose result is only compared: note.
R.Score.OnServerEvent:Connect(function(player, score)
	if Cooldown.active(player) then return end
	if score * 2 > 100 then --@expect RL001
		print("high score")
	end
end)
