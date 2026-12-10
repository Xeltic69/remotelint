-- Wrapped handlers: the function inside a wrapper call is analysed.
-- A wrapper may rate-limit, so RL005 is not reported for wrapped handlers.

-- expect RL001 on `item` (no schema argument, wrapper is unknown)
Remotes.A.OnServerEvent:Connect(RateLimit.wrap(function(player, item)
	return item.Price
end))

-- schema passed to the wrapper: arguments are treated as validated
Remotes.B.OnServerEvent:Connect(Net.validated(t.tuple(t.string), function(player, item)
	return item.Price
end))

-- nested wrappers, named handler
local function onC(player, item)
	return item.Price -- expect RL001
end
Remotes.C.OnServerEvent:Connect(safe(debounce(onC, 1)))

-- costly work in a wrapped handler: no RL005
Remotes.D.OnServerEvent:Connect(RateLimit.wrap(function(player)
	local part = Instance.new("Part")
	part.Parent = workspace
end))

-- OnServerInvoke through a wrapper
Remotes.E.OnServerInvoke = guard(function(player, slot)
	return slot.Data -- expect RL001
end)

-- no function or name inside: still unresolved
Remotes.F.OnServerEvent:Connect(makeHandler(1, 2))
