-- Folder is named "client" but mounted in ServerScriptService: scanned.
local Remotes = game:GetService("ReplicatedStorage").Remotes
Remotes.Damage.OnServerEvent:Connect(function(player, target, amount)
	target.Humanoid:TakeDamage(amount)
end)
