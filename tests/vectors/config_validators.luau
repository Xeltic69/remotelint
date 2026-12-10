-- Used with tests/vectors/config_validators.toml: custom validator and rate limiter.
Remotes.A.OnServerEvent:Connect(function(player, payload)
	if not Guard.payload(payload) then
		return
	end
	print(payload.x)
end)

Remotes.B.OnServerEvent:Connect(function(player)
	if not Gate(player) then
		return
	end
	Instance.new("Part").Parent = workspace
end)

Remotes.C.OnServerEvent:Connect(function(player, payload)
	print(payload.x) -- expect RL001 at level error (config override)
end)
