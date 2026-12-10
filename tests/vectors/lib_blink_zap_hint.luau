-- A required module that is not named like a server module: `.On(fn)` only
-- counts when the first parameter is named like a player.
local Net = require(game:GetService("ReplicatedStorage").Blink)
local Signals = require(script.Parent.Signals)

Net.Buy.On(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

-- Not a handler: an in-process signal with a non-player first parameter.
Signals.RoundEnded.On(function(winner, score)
	winner.leaderstats.Wins.Value += score
end)

-- Not a handler: `On` on a name that is not a required module.
local bus = {}
bus.Changed.On(function(player, value)
	player.leaderstats.Coins.Value += value
end)
