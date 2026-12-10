-- Arguments received through `...` and named with `local a, b = ...`.
Remotes.A.OnServerEvent:Connect(function(player, ...)
	local item, amount = ...
	return item.Price + amount -- expect RL001 item, RL001 amount
end)

Remotes.B.OnServerEvent:Connect(function(player, ...)
	local item = ...
	if typeof(item) ~= "string" then
		return
	end
	return item:upper()
end)
