-- Following calls and handlers across modules (RL001, RL003, RL004): the
-- modules are found through `require` inside the scanned folder.
local R = game.ReplicatedStorage.Remotes
local Wallet = require(script.Parent.Services.WalletService)
local Arena = require(script.Parent.Services.ArenaHandlers)
local Book = require(script.Parent.Services.RoundBook)
local Ping = require(script.Parent.Services.PingLoop)
local Gone = require(script.Parent.Services.NotHere)

R.Pay.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount ~= amount then return end
	Wallet.charge(player, amount) --@expect RL004
end)

R.PayChecked.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount ~= amount then return end
	if amount < 1 or amount > 100 then return end
	Wallet.charge(player, amount)
end)

R.PayCapped.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount ~= amount then return end
	Wallet:chargeCapped(player, amount)
end)

-- The handler itself lives in another module; the finding is shown here.
R.Smash.OnServerEvent:Connect(Arena.smash) --@expect RL003
R.SmashOwned.OnServerEvent:Connect(Arena.smashOwned)

R.Settle.OnServerEvent:Connect(function(player, roundId, move)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" then return end
	Book.get(roundId):Settle(move) --@expect RL001 RL003
end)

-- Modules that call each other are followed once, not forever.
R.Ping.OnServerEvent:Connect(function(player, n)
	if Cooldown.active(player) then return end
	if typeof(n) ~= "number" or n ~= n then return end
	Ping.start(player, n)
end)

-- A module that is not in the folder is not followed.
R.Gone.OnServerEvent:Connect(function(player, n)
	if Cooldown.active(player) then return end
	if typeof(n) ~= "number" or n ~= n then return end
	Gone.use(player, n)
end)
