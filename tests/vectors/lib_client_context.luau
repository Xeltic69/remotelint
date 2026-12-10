-- Client code in a scanned shared module: `Net:Connect`, ByteNet `listen`,
-- Blink/Zap `On` and BridgeNet2 `ReferenceBridge` also register client-side
-- listeners, so they are not handlers in a file with client evidence
-- (LocalPlayer, FireServer, InvokeServer, OnClientEvent, OnClientInvoke).
local Players = game:GetService("Players")
local Net = require(game:GetService("ReplicatedStorage").Packages.Net)
local BridgeNet2 = require(game:GetService("ReplicatedStorage").Packages.BridgeNet2)
local packets = require(game:GetService("ReplicatedStorage").packets)
local Blink = require(game:GetService("ReplicatedStorage").Network.Server)

local localPlayer = Players.LocalPlayer

Net:Connect("Notify", function(player, message)
	print(message.Text)
end)

packets.update.listen(function(data, player)
	print(data.x)
end)

Blink.Update.On(function(player, data)
	print(data.x)
end)

BridgeNet2.ReferenceBridge("Shared"):Connect(function(player, content)
	print(content.x)
end)

-- Net:Handle and ServerBridge are server-only: still handlers. RL001.
Net:Handle("Get", function(player, key)
	return key.Value
end)
