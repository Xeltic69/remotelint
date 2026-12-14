-- A client id picks a server object (RL003): reported when the object is
-- changed with client data and nothing ties it to the sender; silent when
-- the table is the sender's own, an owner or turn is compared, or the
-- sender is handed to the object.
local R = game.ReplicatedStorage.Remotes
local Entities = {}
local Rounds = {}
local Items = { sword = true, bow = true }

R.Label.OnServerEvent:Connect(function(player, entityId, text)
	if Cooldown.active(player) then return end
	if typeof(entityId) ~= "string" or typeof(text) ~= "string" then return end
	local e = Entities[entityId]
	if not e then return end
	e.Label = text --@expect RL003
end)

R.LabelOwned.OnServerEvent:Connect(function(player, entityId, text)
	if Cooldown.active(player) then return end
	if typeof(entityId) ~= "string" or typeof(text) ~= "string" then return end
	local e = Entities[entityId]
	if not e or e.Owner ~= player then return end
	e.Label = text
end)

R.LabelOwn.OnServerEvent:Connect(function(player, text)
	if Cooldown.active(player) then return end
	if typeof(text) ~= "string" then return end
	local e = Entities[player]
	e.Label = text
end)

R.Play.OnServerEvent:Connect(function(player, roundId, move)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" or typeof(move) ~= "string" then return end
	Rounds[roundId]:MakeMove(move) --@expect RL003
end)

R.PlayTurn.OnServerEvent:Connect(function(player, roundId, move)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" or typeof(move) ~= "string" then return end
	Rounds[roundId]:MakeMove(player, move)
end)

R.PlayTurnChecked.OnServerEvent:Connect(function(player, roundId, move)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" or typeof(move) ~= "string" then return end
	local round = Rounds[roundId]
	if not round or round.Turn ~= player then return end
	round:MakeMove(move)
end)

-- Only the key is the client's: nothing client-made is written.
R.Open.OnServerEvent:Connect(function(player, entityId)
	if Cooldown.active(player) then return end
	if typeof(entityId) ~= "string" then return end
	local e = Entities[entityId]
	if e then e.Open = true end
end)

-- Equipping an item the sender may not own.
R.Equip.OnServerEvent:Connect(function(player, itemName)
	if Cooldown.active(player) then return end
	if typeof(itemName) ~= "string" or not Items[itemName] then return end
	player.Data.Equipped.Value = itemName --@expect RL003
end)

R.EquipOwned.OnServerEvent:Connect(function(player, itemName)
	if Cooldown.active(player) then return end
	if typeof(itemName) ~= "string" or not Items[itemName] then return end
	if not player.Data.Inventory:FindFirstChild(itemName) then return end
	player.Data.Equipped.Value = itemName
end)

R.EquipSkin.OnServerEvent:Connect(function(player, skin)
	if Cooldown.active(player) then return end
	if typeof(skin) ~= "string" then return end
	local owned = Owned[player]
	if not owned or not owned[skin] then return end
	player:SetAttribute("EquippedSkin", skin)
end)

R.Tag.OnServerEvent:Connect(function(player, entityId, text)
	if Cooldown.active(player) then return end
	if typeof(entityId) ~= "string" or typeof(text) ~= "string" then return end
	local e = Entities[entityId]
	if not e then return end
	local allowed = canTag(player, text, e)
	if not allowed then return end
	e.Tag = text
end)
