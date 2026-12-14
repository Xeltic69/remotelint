local Pong = require(script.Parent.PongLoop)

local Ping = {}

function Ping.start(player, n)
	return Pong.next(player, n)
end

return Ping
