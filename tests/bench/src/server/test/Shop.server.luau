-- Game code that happens to live in a `test` folder: still scanned.
local R = game.ReplicatedStorage.Buy
R.OnServerEvent:Connect(function(player, item)
	if Cooldown.active(player) then return end
	inventory[item.Name] = true --@expect RL001
end)
