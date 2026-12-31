-- Artex example: Lua 5.1 features
-- Demonstrates closures, upvalues, varargs, methods, loops and strings.
local function make_accumulator(initial)
    local total = initial
    return function(value, ...)
        local extra = 0
        for i = 1, select("#", ...) do
            extra = extra + select(i, ...)
        end
        total = total + value + extra
        return total
    end
end

local accumulator = make_accumulator(10)
print(accumulator(1), accumulator(2, 3, 4))

local counter = { value = 0 }
function counter:increment(step)
    self.value = self.value + step
    return self.value
end
print(counter:increment(3))

local text = "-- not a comment"
print(text, #text, ("hello"):upper(), 1 .. 2, - -5)
