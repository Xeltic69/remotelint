local Arena = {}

function Arena.smash(player, target)
	if typeof(target) ~= "Instance" then return end
	target:Destroy()
end

function Arena.smashOwned(player, target)
	if typeof(target) ~= "Instance" then return end
	if not target:IsDescendantOf(player.Character) then return end
	target:Destroy()
end

return Arena
