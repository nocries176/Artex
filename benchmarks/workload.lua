-- Artex Phase 3 benchmark workload (Lua 5.1 / 5.4 compatible).
--
-- Deterministic and side-effect free except for a short report on stdout. It
-- deliberately mixes the constructs every transformation pass targets:
-- closures with upvalues, for/while/repeat loops, if/elseif/else chains,
-- boolean and numeric constants, tables and repeated/unique string literals.

local function make_encoder(seed)
  local state = seed
  return function(value)
    state = (state * 1103515245 + 12345) % 2147483648
    return value + (state % 97)
  end
end

local function classify(n)
  if n % 2 == 0 then
    return "even-branch-value-for-benchmark"
  elseif n % 3 == 0 then
    return "divisible-by-three-branch-value-01"
  elseif n % 5 == 0 then
    return "divisible-by-five-branch-value-001"
  else
    return "default-branch-value-for-benchmark"
  end
end

local function build_records(count)
  local next_value = make_encoder(42)
  local records = {}
  for i = 1, count do
    local value = next_value(i * 3)
    local label = classify(i)
    local bucket = value % 7
    if bucket == 0 then
      bucket = 7
    end
    records[i] = { id = i, value = value, label = label, bucket = bucket }
  end
  return records
end

local function repeat_label(label, times)
  local parts = {}
  local n = 0
  repeat
    n = n + 1
    parts[n] = label
  until n >= times
  return table.concat(parts, "|")
end

local records = build_records(4000)
local totals = {}
for i = 1, 7 do
  totals[i] = 0
end

local checksum = 0
local index = 1
while index <= #records do
  local record = records[index]
  totals[record.bucket] = totals[record.bucket] + record.value
  checksum = checksum + record.value * record.id
  index = index + 1
end

local flags = { enabled = true, disabled = false, tag = "benchmark-run" }
print("records", #records)
print("checksum", checksum)
print("totals", table.concat(totals, ","))
print("sample", repeat_label(classify(7), 2))
print("flags", tostring(flags.enabled), tostring(flags.disabled), flags.tag)
print(string.format("final %.2f", checksum / 3))
