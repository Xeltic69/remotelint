-- ByteNet (https://github.com/ffrostfall/ByteNet): the server listener gets
-- `(data, player)`, data FIRST (src/process/read.luau: `run_listener(listener,
-- value, player)`). The packet's schema types are enforced by the reader, so
-- RL001 is not reported; float32/float64 are read with buffer.readf32/readf64
-- (NaN and infinity pass), strings are length-prefixed (up to 65535 bytes),
-- `inst` only checks typeof == "Instance" (no ownership).
local ByteNet = require(game:GetService("ReplicatedStorage").Packages.ByteNet)
local packets = require(game:GetService("ReplicatedStorage").packets)

-- Schema-typed: no RL001 on `amount` (e.g. `ByteNet.uint32`). RL004: client
-- value into currency; RL005: state change without a rate limit.
packets.buy.listen(function(amount, player)
	player.leaderstats.Coins.Value += amount
end)

-- `inst` field: an Instance, but not owned. RL003.
packets.dropTool.listen(function(tool, player)
	tool.Parent = workspace
end)

-- Named handler; second parameter is the player.
local function onAim(direction, plr)
	plr.Character.HumanoidRootPart.CFrame = CFrame.new(direction)
end
packets.aim.listen(onAim)

-- A listener that ignores the player still counts in a file that uses ByteNet.
packets.ping.listen(function(data)
	print(data)
end)
