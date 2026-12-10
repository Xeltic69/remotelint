-- RbxUtil Net (https://github.com/Sleitnick/RbxUtil, modules/net/init.luau):
-- `Net:Connect(name, handler)` is OnServerEvent on the server; `Net:Handle`
-- sets OnServerInvoke. `Net:RemoteEvent(name).OnServerEvent` is a plain remote.
local Net = require(game:GetService("ReplicatedStorage").Packages.Net)

Net:Connect("Buy", function(player, item, amount)
	print(item.Name)
	if typeof(amount) ~= "number" then
		return
	end
	player.leaderstats.Coins.Value += amount
end)

Net:Handle("GetPrice", function(player, item)
	return item.Price
end)

Net:RemoteEvent("Drop").OnServerEvent:Connect(function(player, tool)
	tool:Destroy()
end)
