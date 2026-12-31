--!strict
-- Artex example: Luau features
export type Point = { x: number, y: number }
type Mapper<T, U...> = <A>(T, U...) -> (A, U...)

local origin: Point = { x = 0, y = 0 }

local function distance(a: Point, b: Point): number
    local dx = a.x - b.x
    local dy = a.y - b.y
    return math.sqrt(dx * dx + dy * dy)
end

local function make_counter(seed: number)
    local value = seed
    return function(step: number): number
        value += step
        return if value > 0 then value else -value
    end
end

local next_value = make_counter(5)
print(next_value(2), next_value(-1))

local name = "world"
print(`hello {name}, distance={distance(origin, { x = 3, y = 4 })}`)

for i = 1, 5 do
    if i % 2 == 0 then
        continue
    end
    print(i)
end
