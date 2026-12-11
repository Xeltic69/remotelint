-- RL001: client arguments used without any type check.
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Remotes = ReplicatedStorage.Remotes

Remotes.SetName.OnServerEvent:Connect(function(player, name, count)
	print("hello " .. name) -- expect RL001 (name, concatenated)
	for i = 1, count do -- expect RL004 (count, unbounded loop bound; replaces RL001)
		print(i)
	end
end)

Remotes.Equip.OnServerEvent:Connect(function(player, slot)
	local item = slot.Item -- expect RL001 (slot, indexed)
	print(item)
end)

-- Forwarding to another function is not a direct use: no finding.
Remotes.Forward.OnServerEvent:Connect(function(player, payload)
	Handler.process(player, payload)
end)

-- Unused, underscore and vararg parameters: no finding.
Remotes.Ping.OnServerEvent:Connect(function(player, _ignored, ...)
	print(player.Name)
end)
