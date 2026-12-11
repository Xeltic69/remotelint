-- A test script of a vendored library (a GitHub "<repo>-main" download):
-- not game code, skipped.
local Knit = require(script.Parent.Parent.Knit)
local S = Knit.CreateService({ Name = "TestService", Client = { TestEvent = Knit.CreateSignal() } })
function S:KnitStart()
	self.Client.TestEvent:Connect(function(player, msg)
		print(msg:lower())
	end)
end
Knit.Start()
