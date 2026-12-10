-- Inline suppression.
Remotes.A.OnServerEvent:Connect(function(player, a, b, c)
	print(a.x) -- remotelint-ignore: RL001
	-- remotelint-ignore: unvalidated-argument
	print(b.x)
	print(c.x) -- remotelint-ignore: RL004 (wrong rule: still reported)
end)
