-- Client values followed across functions of one file: arguments to
-- parameters, return values, helpers of helpers and methods of objects.
local R = game.ReplicatedStorage.Remotes
local Prices = { sword = 10, shield = 25 }
local Active = {}

-- S1: the returned value is made of the client quantity.
local function totalOf(name, qty)
	return Prices[name] * qty
end
local function takeCoins(player, cost)
	player.leaderstats.Coins.Value -= cost --@expect RL004
end
R.Buy.OnServerEvent:Connect(function(player, name, qty)
	if Cooldown.active(player) then return end
	if typeof(name) ~= "string" or typeof(qty) ~= "number" then return end
	if qty ~= qty or not Prices[name] then return end
	takeCoins(player, totalOf(name, qty))
end)

-- S1b: the same with a quantity that is checked before the call.
local function totalChecked(name, qty)
	return Prices[name] * qty
end
local function takeCoinsChecked(player, cost)
	player.leaderstats.Coins.Value -= cost
end
R.BuyChecked.OnServerEvent:Connect(function(player, name, qty)
	if Cooldown.active(player) then return end
	if typeof(name) ~= "string" or typeof(qty) ~= "number" then return end
	if qty ~= qty or qty < 1 or qty > 99 or not Prices[name] then return end
	takeCoinsChecked(player, totalChecked(name, qty))
end)

-- S2: two helpers deep.
local function deduct(player, n)
	player.leaderstats.Gems.Value -= n --@expect RL004
end
local function applyFee(player, fee)
	deduct(player, fee)
end
R.Fee.OnServerEvent:Connect(function(player, fee)
	if Cooldown.active(player) then return end
	if typeof(fee) ~= "number" or fee ~= fee then return end
	applyFee(player, fee)
end)

-- S2b: the bound is checked before the first call.
local function deductSafe(player, n)
	player.leaderstats.Gems.Value -= n
end
local function applyFeeSafe(player, fee)
	deductSafe(player, fee)
end
R.FeeChecked.OnServerEvent:Connect(function(player, fee)
	if Cooldown.active(player) then return end
	if typeof(fee) ~= "number" or fee ~= fee then return end
	if fee < 1 or fee > 50 then return end
	applyFeeSafe(player, fee)
end)

-- S3: a helper destroys the client's Instance.
local function wreck(target)
	target:Destroy() --@expect RL003
end
R.Wreck.OnServerEvent:Connect(function(player, target)
	if Cooldown.active(player) then return end
	if typeof(target) ~= "Instance" then return end
	wreck(target)
end)

local function wreckOwned(target)
	target:Destroy()
end
R.WreckOwned.OnServerEvent:Connect(function(player, target)
	if Cooldown.active(player) then return end
	if typeof(target) ~= "Instance" then return end
	if not target:IsDescendantOf(player.Character) then return end
	wreckOwned(target)
end)

-- S4: a helper writes a table slot named by the client.
local Saved = {}
local function remember(slot)
	Saved[slot] = true --@expect RL001
end
R.Remember.OnServerEvent:Connect(function(player, slot)
	if Cooldown.active(player) then return end
	remember(slot)
end)

local SavedChecked = {}
local function rememberChecked(slot)
	SavedChecked[slot] = true
end
R.RememberChecked.OnServerEvent:Connect(function(player, slot)
	if Cooldown.active(player) then return end
	if typeof(slot) ~= "string" then return end
	rememberChecked(slot)
end)

-- S5: a function that clamps its argument hands the checks on.
local function clampQty(q)
	return math.clamp(q, 1, 99)
end
local function double(q)
	return q * 2
end
local function pay(player, n)
	player.leaderstats.Gold.Value -= n --@expect RL004
end
local function payClamped(player, n)
	player.leaderstats.Silver.Value -= n
end
R.PayDouble.OnServerEvent:Connect(function(player, qty)
	if Cooldown.active(player) then return end
	if typeof(qty) ~= "number" or qty ~= qty then return end
	local n = double(qty)
	pay(player, n)
end)
R.PayClamp.OnServerEvent:Connect(function(player, qty)
	if Cooldown.active(player) then return end
	if typeof(qty) ~= "number" or qty ~= qty then return end
	local n = clampQty(qty)
	payClamped(player, n)
end)

-- S6: a method of an object picked from a table by the client.
local Round = {}
Round.__index = Round
function Round:Bank(amount)
	self.Pot.Value += amount --@expect RL004
end
R.Bank.OnServerEvent:Connect(function(player, roundId, amount)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" or typeof(amount) ~= "number" or amount ~= amount then return end
	Active[roundId]:Bank(amount) --@expect RL003
end)

-- The sender is passed along: the method decides who may bank.
function Round:BankFor(player, amount)
	if self.Owner ~= player then return end
	self.Last = amount
end
R.BankFor.OnServerEvent:Connect(function(player, roundId, amount)
	if Cooldown.active(player) then return end
	if typeof(roundId) ~= "string" or typeof(amount) ~= "number" or amount ~= amount then return end
	Active[roundId]:BankFor(player, amount)
end)
