-- Without a `ByteNet` name in the file, `x.listen(fn)` only counts when the
-- second parameter is named like a player.
local packets = require(game:GetService("ReplicatedStorage").packets)
local http = require(script.Parent.http)

packets.buy.listen(function(amount, player)
	player.leaderstats.Coins.Value += amount
end)

-- Not a ByteNet listener: no player-like second parameter, not a handler.
http.server.listen(function(request, response)
	response.Parent = workspace
end)

-- `listen(port)`: no function, not a handler and not "unresolved".
http.listen(8080)
