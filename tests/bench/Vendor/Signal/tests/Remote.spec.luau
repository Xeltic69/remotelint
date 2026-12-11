-- A spec of a vendored package (folder with its own wally.toml): skipped.
local R = game.ReplicatedStorage.TestRemote
R.OnServerEvent:Connect(function(player, value)
	print(value + 1) --@known-fp RL001
end)
