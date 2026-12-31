-- Artex Phase 3 benchmark workload (Luau).
--
-- Uses Luau-only syntax (type aliases, type annotations, if-expressions,
-- interpolated strings, continue) in addition to the shared Lua constructs.
-- No Luau runtime is required to measure compilation; execution is only
-- reported when a `luau` interpreter is available on PATH.

type Record = {
  id: number,
  value: number,
  label: string,
  bucket: number,
}

local function make_encoder(seed: number): (number) -> number
  local state = seed
  return function(value: number): number
    state = (state * 1103515245 + 12345) % 2147483648
    return value + (state % 97)
  end
end

local function classify(n: number): string
  if n % 2 == 0 then
    return "even-branch-value-for-luau-benchmark"
  elseif n % 3 == 0 then
    return "divisible-by-three-branch-value-01"
  else
    return "default-branch-value-for-luau-benchmark"
  end
end

local function build_records(count: number): { Record }
  local next_value = make_encoder(42)
  local records: { Record } = {}
  for i = 1, count do
    if i % 17 == 0 then
      continue
    end
    local value = next_value(i * 3)
    local bucket = value % 7
    bucket = if bucket == 0 then 7 else bucket
    records[#records + 1] = {
      id = i,
      value = value,
      label = classify(i),
      bucket = bucket,
    }
  end
  return records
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
print("sample", `{classify(7)}|{classify(7)}`)
print("flags", tostring(flags.enabled), tostring(flags.disabled), flags.tag)
print(string.format("final %.2f", checksum / 3))
