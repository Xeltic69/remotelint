-- Every argument is validated in a recognised way: no findings expected.
local t = require(script.Parent.t)
local Items = require(script.Parent.Items)

Remotes.A.OnServerEvent:Connect(function(player, name)
	if typeof(name) ~= "string" or #name > 20 then
		return
	end
	print("hi " .. name)
end)

Remotes.B.OnServerEvent:Connect(function(player, mode)
	if mode == "fast" or mode == "slow" then
		print(mode .. "!")
	end
end)

Remotes.C.OnServerEvent:Connect(function(player, itemId)
	local item = Items[itemId]
	if not item then
		return
	end
	print(itemId .. item.Name)
end)

local check = t.tuple(t.string, t.number)
Remotes.D.OnServerEvent:Connect(function(player, a, b)
	assert(check(a, b))
	print(a .. b)
end)

Remotes.E.OnServerEvent:Connect(function(player, data)
	if not t.table(data) then
		return
	end
	print(data.x)
end)

Remotes.F.OnServerEvent:Connect(function(player, opts)
	if not isValidOptions(opts) then
		return
	end
	print(opts.volume)
end)
