-- RL006: server-side InvokeClient.
local rf = game.ReplicatedStorage.GetInput

local function ask(player)
	local answer = rf:InvokeClient(player) -- expect RL006
	return answer
end

local ok = game.ReplicatedStorage.Remotes.Confirm:InvokeClient(somePlayer) -- expect RL006
