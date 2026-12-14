local RoundBook = {}
local active = {}

local Round = {}
Round.__index = Round

function Round:Settle(move)
	self.moves[move] = true
end

function RoundBook.get(id)
	return active[id]
end

return RoundBook
