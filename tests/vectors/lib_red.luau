-- Red 2.0 (https://github.com/red-blox/Red, archived): `Event:Server():On(
-- function(Player, ...))`; the event's Validate function runs on the arguments
-- (lib/Event/Server.luau), so RL001 is not reported.
local Red = require(game:GetService("ReplicatedStorage").Packages.Red)
local Events = require(game:GetService("ReplicatedStorage").Events)

Events.Buy:Server():On(function(Player, Amount)
	Player.leaderstats.Coins.Value += Amount
end)
