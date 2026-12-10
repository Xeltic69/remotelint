-- Blink/Zap: `.X.On(fn)` without a player-like first parameter only counts
-- when the required module is named like a generated server module (a path
-- segment such as `Server` or `ServerNet`). Living under
-- ServerScriptService or containing `server` inside another word
-- (`Observers`) is not enough.
local ServerScriptService = game:GetService("ServerScriptService")
local Events = require(game.ServerScriptService.Events)
local Observers = require(game.ReplicatedStorage.Packages.Observers)
local Net = require(ServerScriptService.Network.Server)

-- Not a handler: a server-internal signal module.
Events.PlayerDied.On(function(victim, weapon)
	weapon:Destroy()
end)

-- Not a handler: `observers` contains `server`.
Observers.Character.On(function(char, model)
	model.Parent = workspace
end)

-- Generated server module: counts without a player-like name.
Net.Buy.On(function(who, amount)
	who.leaderstats.Coins.Value += amount
end)
