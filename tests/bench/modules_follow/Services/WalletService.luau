local Wallet = {}

function Wallet.charge(player, cost)
	player.leaderstats.Coins.Value -= cost
end

function Wallet:chargeCapped(player, cost)
	if cost < 1 or cost > 100 then return end
	player.leaderstats.Coins.Value -= cost
end

return Wallet
