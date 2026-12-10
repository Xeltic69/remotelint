-- Packet by Suphi Kaner (https://devforum.roblox.com/t/packet-networking-library/3573907):
-- `packet.OnServerEvent:Connect(function(player, ...))` with values read by
-- the packet's declared types (RL001 off). NumberF32/F64 can be NaN; RL004
-- and RL003 stay.
local Packet = require(game:GetService("ReplicatedStorage").Packet)
local Packets = require(game:GetService("ReplicatedStorage").Packets)

local useItem = Packet("UseItem", Packet.NumberU8, Packet.Vector3F32)
useItem.OnServerEvent:Connect(function(player, slot, aim)
	print(slot + 1, aim.X)
	player.leaderstats.Coins.Value += slot
end)

Packets.Drop.OnServerEvent:Connect(function(player, tool)
	tool:Destroy()
end)

Packets.GetInventory.OnServerInvoke = function(player, page)
	return page * 10
end
