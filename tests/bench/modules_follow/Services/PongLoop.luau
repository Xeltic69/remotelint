local Ping = require(script.Parent.PingLoop)

local Pong = {}

function Pong.next(player, n)
	return Ping.start(player, n)
end

return Pong
