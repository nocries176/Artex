-- Artex VM runtime template (format v1, milestone 4.4)
--
-- Bootstrap: every host primitive is captured once into locals and validated
-- before any user statement or bytecode can run. After this block the runtime
-- never reads a global through its own function environment. The default
-- template uses a weak closure->descriptor registry, so setmetatable is a
-- mandatory prerequisite alongside the core primitives.

local __rt_getfenv = getfenv
local __rt_setfenv = setfenv
local __rt_select = select
local __rt_unpack = unpack
local __rt_error = error
local __rt_type = type
local __rt_setmetatable = setmetatable
local __rt_string = string
local __rt_math = math

local function __artex_require(name, value, expected)
  if __rt_type(value) ~= expected then
    __rt_error("artex vm: runtime prerequisite missing or invalid: " .. name, 0)
  end
end

-- `type` and `error` are validated first so every subsequent failure raises
-- the structured prerequisite error; when either is unusable, the bootstrap
-- fails with a plain Lua runtime error before any user code runs.
__artex_require("type", __rt_type, "function")
__artex_require("error", __rt_error, "function")
__artex_require("getfenv", __rt_getfenv, "function")
__artex_require("setfenv", __rt_setfenv, "function")
__artex_require("select", __rt_select, "function")
__artex_require("unpack", __rt_unpack, "function")
__artex_require("setmetatable", __rt_setmetatable, "function")
__artex_require("string", __rt_string, "table")

local __rt_sbyte = __rt_string.byte
local __rt_schar = __rt_string.char
local __rt_ssub = __rt_string.sub
__artex_require("string.byte", __rt_sbyte, "function")
__artex_require("string.char", __rt_schar, "function")
__artex_require("string.sub", __rt_ssub, "function")

__artex_require("math", __rt_math, "table")
local __rt_floor = __rt_math.floor
__artex_require("math.floor", __rt_floor, "function")

-- Weak closure -> descriptor registry. The closure also holds the descriptor
-- as an upvalue, so descriptors survive while their closure is reachable and
-- are collected with it.
local __artex_registry = __rt_setmetatable({}, { __mode = "kv" })

-- The bytecode blob is embedded as a quoted Lua string literal. The build
-- pipeline replaces this placeholder token with Lua 5.1 decimal escapes.
local __artex_blob = "__ARTEX_BYTECODE_BYTES__"
local __artex_cached_module = nil

local function __artex_invalid(reason)
  __rt_error("artex vm: invalid bytecode: " .. reason, 0)
end

local function __artex_fail(message)
  __rt_error("artex vm: " .. message, 0)
end

-- ---------------------------------------------------------------------------
-- Little-endian reader primitives (all bounds checked before reads)
-- ---------------------------------------------------------------------------

local function __artex_u8(blob, pos, limit, what)
  if pos < 1 or pos > limit then
    __artex_invalid("truncated " .. what)
  end
  return __rt_sbyte(blob, pos)
end

local function __artex_u16(blob, pos, limit, what)
  if pos < 1 or pos + 1 > limit then
    __artex_invalid("truncated " .. what)
  end
  local b1 = __rt_sbyte(blob, pos)
  local b2 = __rt_sbyte(blob, pos + 1)
  return b1 + b2 * 256
end

local function __artex_u32(blob, pos, limit, what)
  if pos < 1 or pos + 3 > limit then
    __artex_invalid("truncated " .. what)
  end
  local b1 = __rt_sbyte(blob, pos)
  local b2 = __rt_sbyte(blob, pos + 1)
  local b3 = __rt_sbyte(blob, pos + 2)
  local b4 = __rt_sbyte(blob, pos + 3)
  return b1 + b2 * 256 + b3 * 65536 + b4 * 16777216
end

-- Reconstruct an IEEE-754 binary64 from its 8 little-endian bytes using
-- integer bit fields and powers of two (never decimal text conversion).
-- NaN payload/sign bits are normalized to the host NaN: documented limitation.
local function __artex_f64(blob, pos, limit)
  if pos < 1 or pos + 7 > limit then
    __artex_invalid("truncated number constant")
  end
  local lo = __artex_u32(blob, pos, limit, "number constant")
  local hi = __artex_u32(blob, pos + 4, limit, "number constant")
  local sign = 1
  if hi >= 2147483648 then
    sign = -1
    hi = hi - 2147483648
  end
  local exponent = __rt_floor(hi / 1048576)
  local mantissa_hi = hi - exponent * 1048576
  local mantissa = mantissa_hi * 4294967296 + lo

  if exponent == 2047 then
    if mantissa == 0 then
      if sign < 0 then
        return -1 / 0
      end
      return 1 / 0
    end
    -- NaN: arithmetic creation yields a host quiet NaN; payload and sign
    -- are not preserved across Lua 5.1 numbers.
    return 0 / 0
  end

  if exponent == 0 then
    if mantissa == 0 then
      local zero = 0.0
      if sign < 0 then
        return -zero
      end
      return zero
    end
    local value = mantissa * (2 ^ (-1074))
    if sign < 0 then
      return -value
    end
    return value
  end

  local significand = 4503599627370496 + mantissa
  local value = significand * (2 ^ (exponent - 1075))
  if sign < 0 then
    return -value
  end
  return value
end

-- ---------------------------------------------------------------------------
-- Word-level canonical instruction validation and section parsers
-- ---------------------------------------------------------------------------

-- The canonical rules are the exact v1 ISA rules from section 6.2.
local function __artex_check_canonical(op, a, b, c)
  if op < 0 or op > 38 then
    __artex_invalid("invalid opcode")
  end

  if op == 0 then -- MOVE AB C=0
    if c ~= 0 then __artex_invalid("non-canonical C field") end
  elseif op == 1 then -- LOADK ABx
  elseif op == 2 then -- LOADNIL AB C=0, B>=1
    if c ~= 0 then __artex_invalid("non-canonical C field") end
    if b == 0 then __artex_invalid("LOADNIL requires B >= 1") end
  elseif op == 3 then -- LOADBOOL ABC, B/C booleans
    if b ~= 0 and b ~= 1 then __artex_invalid("invalid LOADBOOL B operand") end
    if c ~= 0 and c ~= 1 then __artex_invalid("invalid LOADBOOL C operand") end
  elseif op == 4 then -- NEWTABLE A
    if b ~= 0 or c ~= 0 then __artex_invalid("non-canonical field") end
  elseif op == 5 or op == 6 then -- GETTABLE/SETTABLE ABC
  elseif op == 7 or op == 8 then -- GETGLOBAL/SETGLOBAL ABx
  elseif op >= 9 and op <= 19 then -- arithmetic/concat/comparison ABC
  elseif op == 20 or op == 21 or op == 22 then -- UNM/NOT/LEN AB C=0
    if c ~= 0 then __artex_invalid("non-canonical C field") end
  elseif op == 23 then -- JMP AsBx, A=0
    if a ~= 0 then __artex_invalid("JMP requires A=0") end
  elseif op == 24 or op == 25 then -- JMPIF/JMPIFNOT AsBx
  elseif op == 26 then -- CALL ABC
  elseif op == 27 or op == 28 or op == 29 then -- TAILCALL/RETURN/VARARG AB C=0
    if c ~= 0 then __artex_invalid("non-canonical C field") end
    if op == 28 and b == 1 and a ~= 0 then
      __artex_invalid("RETURN B=1 requires A=0")
    end
  elseif op == 30 then -- CLOSURE ABx
  elseif op == 31 or op == 32 then -- GETUPVAL/SETUPVAL AB C=0
    if c ~= 0 then __artex_invalid("non-canonical C field") end
  elseif op == 33 then -- NEWCELL A
    if b ~= 0 or c ~= 0 then __artex_invalid("non-canonical field") end
  elseif op == 34 or op == 35 then -- GETCELL/SETCELL AB C=0
    if c ~= 0 then __artex_invalid("non-canonical C field") end
  elseif op == 36 or op == 37 then -- FORPREP/FORLOOP AsBx
  elseif op == 38 then -- SETLIST ABC, A < B, C < B, A != C
    if not (a < b and c < b and a ~= c) then
      __artex_invalid("invalid SETLIST operands")
    end
  else
    __artex_invalid("invalid opcode")
  end
end

local function __artex_parse_constants(module, blob, start_pos, length)
  local finish = start_pos + length - 1
  if length < 4 then
    __artex_invalid("truncated CONSTANTS section")
  end
  local count = __artex_u32(blob, start_pos, finish, "CONSTANTS count")
  if count > 65536 then
    __artex_invalid("invalid constant count")
  end
  local pos = start_pos + 4
  local values = {}
  local kinds = {}
  for i = 1, count do
    if pos > finish then
      __artex_invalid("truncated CONSTANTS section")
    end
    local tag = __rt_sbyte(blob, pos)
    pos = pos + 1
    if tag == 0 then
      values[i] = nil
      kinds[i] = "nil"
    elseif tag == 1 then
      values[i] = false
      kinds[i] = "boolean"
    elseif tag == 2 then
      values[i] = true
      kinds[i] = "boolean"
    elseif tag == 3 then
      if pos + 7 > finish then
        __artex_invalid("truncated number constant")
      end
      values[i] = __artex_f64(blob, pos, finish)
      kinds[i] = "number"
      pos = pos + 8
    elseif tag == 4 then
      local string_len = __artex_u32(blob, pos, finish, "string constant length")
      pos = pos + 4
      if string_len > finish - pos + 1 then
        __artex_invalid("truncated string constant")
      end
      if string_len == 0 then
        values[i] = ""
      else
        values[i] = __rt_ssub(blob, pos, pos + string_len - 1)
      end
      kinds[i] = "string"
      pos = pos + string_len
    else
      __artex_invalid("invalid constant tag")
    end
  end
  if pos ~= finish + 1 then
    __artex_invalid("trailing bytes in CONSTANTS section")
  end
  module.constants = values
  module.constant_kinds = kinds
  module.nconst = count
end

local function __artex_parse_prototypes(module, blob, start_pos, length)
  local finish = start_pos + length - 1
  if length < 4 then
    __artex_invalid("truncated PROTOTYPES section")
  end
  local count = __artex_u32(blob, start_pos, finish, "PROTOTYPES count")
  if count < 1 or count > 65536 then
    __artex_invalid("invalid prototype count")
  end
  local pos = start_pos + 4
  local remaining = finish - pos + 1
  -- Minimum record: 9 header bytes + 4-byte code_len + one 4-byte word.
  if count * 13 > remaining then
    __artex_invalid("truncated PROTOTYPES section")
  end

  local prototypes = {}
  for proto_index = 1, count do
    local param_count = __artex_u8(blob, pos, finish, "prototype header")
    pos = pos + 1
    local is_vararg = __artex_u8(blob, pos, finish, "prototype header")
    pos = pos + 1
    local max_registers = __artex_u8(blob, pos, finish, "prototype header")
    pos = pos + 1
    local upvalue_count = __artex_u16(blob, pos, finish, "prototype header")
    pos = pos + 2

    if is_vararg ~= 0 and is_vararg ~= 1 then
      __artex_invalid("invalid vararg flag")
    end
    if max_registers == 0 then
      __artex_invalid("invalid max_registers 0")
    end
    if param_count > max_registers then
      __artex_invalid("param_count exceeds max_registers")
    end
    if upvalue_count > 200 then
      __artex_invalid("invalid upvalue count")
    end

    local upvalues = {}
    for descriptor = 1, upvalue_count do
      local source = __artex_u8(blob, pos, finish, "upvalue descriptor")
      pos = pos + 1
      local index = __artex_u16(blob, pos, finish, "upvalue descriptor")
      pos = pos + 2
      local limit
      if source == 0 then
        limit = 256
      elseif source == 1 then
        limit = 200
      else
        __artex_invalid("invalid upvalue source")
      end
      if index >= limit then
        __artex_invalid("upvalue descriptor out of range")
      end
      upvalues[descriptor] = { source = source, index = index }
    end

    local code_len = __artex_u32(blob, pos, finish, "code length")
    pos = pos + 4
    if code_len < 1 or code_len > 65535 then
      __artex_invalid("invalid code length")
    end
    if code_len * 4 > finish - pos + 1 then
      __artex_invalid("truncated prototype code")
    end

    -- Decode each instruction word exactly once into dispatch arrays.
    local ops = {}
    local as = {}
    local bs = {}
    local cs = {}
    for pc = 1, code_len do
      local op = __rt_sbyte(blob, pos)
      local a = __rt_sbyte(blob, pos + 1)
      local b = __rt_sbyte(blob, pos + 2)
      local c = __rt_sbyte(blob, pos + 3)
      pos = pos + 4
      __artex_check_canonical(op, a, b, c)
      ops[pc] = op
      as[pc] = a
      bs[pc] = b
      cs[pc] = c
    end

    prototypes[proto_index] = {
      param_count = param_count,
      is_vararg = (is_vararg == 1),
      max_registers = max_registers,
      upvalues = upvalues,
      nupvalues = upvalue_count,
      code_len = code_len,
      ops = ops,
      as = as,
      bs = bs,
      cs = cs,
    }
  end

  if pos ~= finish + 1 then
    __artex_invalid("trailing bytes in PROTOTYPES section")
  end
  module.prototypes = prototypes
  module.nproto = count
end

local function __artex_parse_entry(module, blob, start_pos, length)
  local finish = start_pos + length - 1
  if length < 4 then
    __artex_invalid("truncated ENTRY section")
  end
  local root_count = __artex_u32(blob, start_pos, finish, "ENTRY root count")
  if root_count > module.nproto then
    __artex_invalid("invalid root count")
  end
  local pos = start_pos + 4
  if root_count * 6 > finish - pos + 1 then
    __artex_invalid("truncated ENTRY section")
  end
  local roots = {}
  local root_set = {}
  for root_index = 1, root_count do
    if pos + 5 > finish then
      __artex_invalid("truncated ENTRY section")
    end
    local proto_index = __artex_u32(blob, pos, finish, "ENTRY root")
    local capture_count = __artex_u16(blob, pos + 4, finish, "ENTRY capture count")
    pos = pos + 6
    if proto_index >= module.nproto then
      __artex_invalid("root prototype index out of range")
    end
    if root_set[proto_index + 1] then
      __artex_invalid("duplicate root prototype")
    end
    local proto = module.prototypes[proto_index + 1]
    if capture_count ~= proto.nupvalues then
      __artex_invalid("root capture count mismatch")
    end
    root_set[proto_index + 1] = true
    roots[root_index] = {
      proto_index = proto_index,
      capture_count = capture_count,
    }
  end
  if pos ~= finish + 1 then
    __artex_invalid("trailing bytes in ENTRY section")
  end
  module.roots = roots
  module.root_set = root_set
  module.nroots = root_count
end

-- ---------------------------------------------------------------------------
-- Module-dependent static validation (section 7.5 Phase C)
-- ---------------------------------------------------------------------------

local function __artex_check_reg(proto, reg)
  if reg < 0 or reg >= proto.max_registers then
    __artex_invalid("register operand out of range")
  end
end

local function __artex_check_range(proto, first, last)
  if first < 0 or last >= proto.max_registers then
    __artex_invalid("register range out of range")
  end
end

local function __artex_check_const(module, index, require_string)
  if index < 0 or index >= module.nconst then
    __artex_invalid("constant index out of range")
  end
  if require_string and module.constant_kinds[index + 1] ~= "string" then
    __artex_invalid("global constant is not a string")
  end
end

local function __artex_check_target(proto, pc_one_based, sbx)
  -- zero-based target = (pc_one_based - 1) + 1 + sbx = pc_one_based + sbx
  local target = pc_one_based + sbx
  if target < 0 or target >= proto.code_len then
    __artex_invalid("jump target out of range")
  end
end

local function __artex_check_fallthrough(proto, pc_one_based)
  if pc_one_based >= proto.code_len then
    __artex_invalid("missing fallthrough instruction")
  end
end

local function __artex_validate_prototype(module, proto_index)
  local proto = module.prototypes[proto_index]
  local max_registers = proto.max_registers
  local nupvalues = proto.nupvalues
  for pc = 1, proto.code_len do
    local op = proto.ops[pc]
    local a = proto.as[pc]
    local b = proto.bs[pc]
    local c = proto.cs[pc]
    local bx = b + c * 256
    local sbx = bx
    if sbx >= 32768 then
      sbx = sbx - 65536
    end

    if op == 0 then -- MOVE
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
    elseif op == 1 then -- LOADK
      __artex_check_reg(proto, a)
      __artex_check_const(module, bx, false)
    elseif op == 2 then -- LOADNIL
      __artex_check_reg(proto, a)
      __artex_check_range(proto, a, a + b - 1)
    elseif op == 3 then -- LOADBOOL
      __artex_check_reg(proto, a)
      if c == 1 and pc + 1 >= proto.code_len then
        __artex_invalid("LOADBOOL skip target out of range")
      end
    elseif op == 4 or op == 33 then -- NEWTABLE / NEWCELL
      __artex_check_reg(proto, a)
    elseif op == 5 or op == 6 then -- GETTABLE / SETTABLE
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
      __artex_check_reg(proto, c)
    elseif op == 7 or op == 8 then -- GETGLOBAL / SETGLOBAL
      __artex_check_reg(proto, a)
      __artex_check_const(module, bx, true)
    elseif op >= 9 and op <= 19 then -- arithmetic/concat/comparison
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
      __artex_check_reg(proto, c)
    elseif op == 20 or op == 21 or op == 22 then -- UNM / NOT / LEN
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
    elseif op == 23 then -- JMP
      __artex_check_target(proto, pc, sbx)
    elseif op == 24 or op == 25 then -- JMPIF / JMPIFNOT
      __artex_check_reg(proto, a)
      __artex_check_target(proto, pc, sbx)
      __artex_check_fallthrough(proto, pc)
    elseif op == 26 then -- CALL
      __artex_check_reg(proto, a)
      if b ~= 0 then
        __artex_check_range(proto, a, a + b - 1)
      end
      if c >= 2 then
        __artex_check_range(proto, a, a + c - 2)
      end
    elseif op == 27 then -- TAILCALL
      __artex_check_reg(proto, a)
      if b ~= 0 then
        __artex_check_range(proto, a, a + b - 1)
      end
    elseif op == 28 then -- RETURN
      if b == 0 or b == 1 then
        __artex_check_reg(proto, a)
      else
        __artex_check_range(proto, a, a + b - 2)
      end
    elseif op == 29 then -- VARARG
      __artex_check_reg(proto, a)
      if b >= 2 then
        __artex_check_range(proto, a, a + b - 2)
      end
    elseif op == 30 then -- CLOSURE
      __artex_check_reg(proto, a)
      if bx >= module.nproto then
        __artex_invalid("closure child prototype index out of range")
      end
      local child = module.prototypes[bx + 1]
      for d = 1, child.nupvalues do
        local descriptor = child.upvalues[d]
        if descriptor.source == 0 then
          if descriptor.index >= max_registers then
            __artex_invalid("closure parent register out of range")
          end
        else
          if descriptor.index >= nupvalues then
            __artex_invalid("closure parent upvalue out of range")
          end
        end
      end
    elseif op == 31 or op == 32 then -- GETUPVAL / SETUPVAL
      __artex_check_reg(proto, a)
      if b >= nupvalues then
        __artex_invalid("upvalue index out of range")
      end
    elseif op == 34 or op == 35 then -- GETCELL / SETCELL
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
    elseif op == 36 or op == 37 then -- FORPREP / FORLOOP
      __artex_check_range(proto, a, a + 2)
      __artex_check_target(proto, pc, sbx)
      __artex_check_fallthrough(proto, pc)
    elseif op == 38 then -- SETLIST
      __artex_check_reg(proto, a)
      __artex_check_reg(proto, b)
      __artex_check_reg(proto, c)
    end
  end

  local last = proto.ops[proto.code_len]
  if last ~= 28 and last ~= 27 and last ~= 23 then
    __artex_invalid("last instruction is not a terminating instruction")
  end
end

local function __artex_validate_module(module)
  for proto_index = 1, module.nproto do
    __artex_validate_prototype(module, proto_index)
  end
end

-- ---------------------------------------------------------------------------
-- Complete strict container loader (no bytecode execution here)
-- ---------------------------------------------------------------------------

local function __artex_load(blob)
  if __rt_type(blob) ~= "string" then
    __artex_invalid("blob is not a string")
  end
  local blob_len = #blob
  if blob_len < 16 then
    __artex_invalid("truncated header")
  end

  if __rt_sbyte(blob, 1) ~= 65 or __rt_sbyte(blob, 2) ~= 82
      or __rt_sbyte(blob, 3) ~= 84 or __rt_sbyte(blob, 4) ~= 88 then
    __artex_invalid("invalid magic")
  end
  if __rt_sbyte(blob, 5) ~= 1 then
    __artex_invalid("unsupported format major")
  end
  if __rt_sbyte(blob, 6) ~= 0 then
    __artex_invalid("unsupported format minor")
  end
  if __rt_sbyte(blob, 7) ~= 1 then
    __artex_invalid("unsupported dialect")
  end
  if __rt_sbyte(blob, 8) ~= 0 then
    __artex_invalid("non-zero header flags")
  end
  local section_count = __artex_u16(blob, 9, 16, "header")
  if section_count == 0 then
    __artex_invalid("no sections")
  end
  local payload_len = __artex_u32(blob, 11, 16, "header")
  if payload_len ~= blob_len - 16 then
    __artex_invalid("payload length mismatch")
  end
  if __artex_u16(blob, 15, 16, "header") ~= 0 then
    __artex_invalid("non-zero reserved header field")
  end
  -- The layout-defined section header is 6 bytes:
  -- kind u8 + flags u8 + length u32.
  if section_count * 6 > payload_len then
    __artex_invalid("section count exceeds payload")
  end

  local payload_end = 16 + payload_len -- inclusive last payload byte
  local offset = 17
  local constants_start, constants_len
  local prototypes_start, prototypes_len
  local entry_start, entry_len

  for _ = 1, section_count do
    if offset + 5 > payload_end then
      __artex_invalid("truncated section header")
    end
    local kind = __rt_sbyte(blob, offset)
    local flags = __rt_sbyte(blob, offset + 1)
    local length = __artex_u32(blob, offset + 2, payload_end, "section header")
    if flags ~= 0 and flags ~= 1 then
      __artex_invalid("invalid section flags")
    end
    if kind == 0 then
      __artex_invalid("invalid section kind 0")
    end
    if kind == 4 then
      __artex_invalid("forbidden DEBUG section")
    end
    local data_start = offset + 6
    if length > payload_end - data_start + 1 then
      __artex_invalid("section length out of bounds")
    end

    if kind >= 1 and kind <= 3 then
      if flags ~= 0 then
        __artex_invalid("optional flag on required section")
      end
      if kind == 1 then
        if constants_start ~= nil then
          __artex_invalid("duplicate CONSTANTS section")
        end
        constants_start = data_start
        constants_len = length
      elseif kind == 2 then
        if prototypes_start ~= nil then
          __artex_invalid("duplicate PROTOTYPES section")
        end
        prototypes_start = data_start
        prototypes_len = length
      else
        if entry_start ~= nil then
          __artex_invalid("duplicate ENTRY section")
        end
        entry_start = data_start
        entry_len = length
      end
    else
      if flags == 0 then
        __artex_invalid("unknown required section")
      end
      -- Unknown optional section: skipped strictly by its declared length.
    end

    offset = data_start + length
  end

  if offset ~= payload_end + 1 then
    __artex_invalid("trailing payload bytes")
  end
  if constants_start == nil or prototypes_start == nil or entry_start == nil then
    __artex_invalid("missing required section")
  end

  local module = {
    constants = {},
    constant_kinds = {},
    nconst = 0,
    prototypes = {},
    nproto = 0,
    roots = {},
    root_set = {},
    nroots = 0,
  }
  __artex_parse_constants(module, blob, constants_start, constants_len)
  __artex_parse_prototypes(module, blob, prototypes_start, prototypes_len)
  __artex_parse_entry(module, blob, entry_start, entry_len)
  __artex_validate_module(module)
  return module
end

local function __artex_module()
  if __artex_cached_module == nil then
    __artex_cached_module = __artex_load(__artex_blob)
  end
  return __artex_cached_module
end

-- ---------------------------------------------------------------------------
-- Frame model, register/spill storage and open-range helpers
-- ---------------------------------------------------------------------------

local function __artex_new_frame(module, proto_index, fn, captures, args, nargs)
  local proto = module.prototypes[proto_index + 1]
  local regs = {}
  local i
  for i = 1, proto.max_registers do
    regs[i] = nil
  end
  for i = 1, proto.param_count do
    if i <= nargs then
      regs[i] = args[i]
    end
  end

  local frame = {
    module = module,
    proto = proto,
    proto_index = proto_index,
    fn = fn,
    regs = regs,
    spill = {},
    -- Captures are cells (tables); closure/upvalue execution is milestone 4.6.
    cells = captures,
    pc = 0,
    open_base = 0,
    top = 0,
    open_valid = false,
    varargs = nil,
    nvarargs = 0,
  }

  if proto.is_vararg then
    local varargs = {}
    local extra = nargs - proto.param_count
    if extra < 0 then
      extra = 0
    end
    for i = 1, extra do
      varargs[i] = args[proto.param_count + i]
    end
    frame.varargs = varargs
    frame.nvarargs = extra
  end
  return frame
end

local function __artex_read_reg(frame, index)
  if index < 0 or index >= frame.proto.max_registers then
    __artex_invalid("register operand out of range")
  end
  return frame.regs[index + 1]
end

local function __artex_write_reg(frame, index, value)
  if index < 0 or index >= frame.proto.max_registers then
    __artex_invalid("register operand out of range")
  end
  frame.regs[index + 1] = value
end

local function __artex_read_addr(frame, addr)
  if addr < 0 then
    __artex_invalid("negative register address")
  end
  if addr < frame.proto.max_registers then
    return frame.regs[addr + 1]
  end
  local value = frame.spill[addr - frame.proto.max_registers + 1]
  if value == nil then
    return nil
  end
  return value
end

local function __artex_write_addr(frame, addr, value)
  if addr < 0 then
    __artex_invalid("negative register address")
  end
  if addr < frame.proto.max_registers then
    frame.regs[addr + 1] = value
  else
    -- Sparse assignment leaves holes as nil; the explicit top/range count
    -- never uses '#'.
    frame.spill[addr - frame.proto.max_registers + 1] = value
  end
end

local function __artex_clear_addr(frame, addr)
  __artex_write_addr(frame, addr, nil)
end

local function __artex_expire_open(frame)
  if frame.open_valid then
    frame.open_valid = false
  end
end

local function __artex_arm_open(frame, base, value_count)
  if base < 0 or value_count < 0 then
    __artex_invalid("negative open range")
  end
  frame.open_base = base
  frame.top = base + value_count
  frame.open_valid = true
  return frame
end

-- Guard order is normative: active, exact base, then top >= open_base.
local function __artex_check_open(frame, expected_base)
  if not frame.open_valid then
    __artex_invalid("no active open range")
  end
  if frame.open_base ~= expected_base then
    __artex_invalid("open range base mismatch")
  end
  if frame.top < frame.open_base then
    __artex_invalid("open range underflow")
  end
  return true
end

local function __artex_consume_open(frame, expected_base)
  __artex_check_open(frame, expected_base)
  local values = {}
  local count = 0
  for addr = frame.open_base, frame.top - 1 do
    count = count + 1
    values[count] = __artex_read_addr(frame, addr)
  end
  __artex_expire_open(frame)
  return count, values
end

-- ---------------------------------------------------------------------------
-- Milestone 4.4 execution subset
-- ---------------------------------------------------------------------------

local function __artex_is_space_byte(byte)
  return byte == 32 or byte == 9 or byte == 10 or byte == 11 or byte == 12 or byte == 13
end

local function __artex_is_digit_byte(byte)
  return byte >= 48 and byte <= 57
end

local function __artex_is_hex_byte(byte)
  return (byte >= 48 and byte <= 57)
      or (byte >= 65 and byte <= 70)
      or (byte >= 97 and byte <= 102)
end

-- Lexical gate mirroring the reference parser before Lua's own numeric
-- coercion (`value + 0`) supplies the exact host `strtod` result.
local function __artex_is_lua_number_string(text)
  local length = #text
  for i = 1, length do
    local byte = __rt_sbyte(text, i)
    if byte == 110 or byte == 78 then
      return false
    end
  end
  local first = 1
  while first <= length and __artex_is_space_byte(__rt_sbyte(text, first)) do
    first = first + 1
  end
  local last = length
  while last >= first and __artex_is_space_byte(__rt_sbyte(text, last)) do
    last = last - 1
  end
  if first > last then
    return false
  end

  local has_hex_marker = false
  local i
  for i = first, last do
    local byte = __rt_sbyte(text, i)
    if byte == 120 or byte == 88 then
      has_hex_marker = true
      break
    end
  end
  local pos = first
  local byte = __rt_sbyte(text, pos)
  if byte == 43 or byte == 45 then
    pos = pos + 1
  end

  if has_hex_marker then
    if pos + 1 > last then
      return false
    end
    if __rt_sbyte(text, pos) ~= 48 then
      return false
    end
    byte = __rt_sbyte(text, pos + 1)
    if byte ~= 120 and byte ~= 88 then
      return false
    end
    pos = pos + 2
    if pos > last then
      return false
    end
    local significant = 0
    local started = false
    for i = pos, last do
      byte = __rt_sbyte(text, i)
      if not __artex_is_hex_byte(byte) then
        return false
      end
      if byte ~= 48 then
        started = true
      end
      if started then
        significant = significant + 1
      end
    end
    -- Matches the reference parser's u64 hex-integer acceptance bound.
    return significant <= 16
  end

  if pos > last then
    return false
  end
  local digits = 0
  while pos <= last and __artex_is_digit_byte(__rt_sbyte(text, pos)) do
    digits = digits + 1
    pos = pos + 1
  end
  if pos <= last and __rt_sbyte(text, pos) == 46 then
    pos = pos + 1
    while pos <= last and __artex_is_digit_byte(__rt_sbyte(text, pos)) do
      digits = digits + 1
      pos = pos + 1
    end
  end
  if digits == 0 then
    return false
  end
  if pos <= last then
    byte = __rt_sbyte(text, pos)
    if byte == 101 or byte == 69 then
      pos = pos + 1
      if pos <= last then
        byte = __rt_sbyte(text, pos)
        if byte == 43 or byte == 45 then
          pos = pos + 1
        end
      end
      local exponent_digits = 0
      while pos <= last and __artex_is_digit_byte(__rt_sbyte(text, pos)) do
        exponent_digits = exponent_digits + 1
        pos = pos + 1
      end
      if exponent_digits == 0 then
        return false
      end
    end
  end
  return pos > last
end

local function __artex_for_number(value, what)
  if __rt_type(value) == "number" then
    return value
  end
  if __rt_type(value) == "string" and __artex_is_lua_number_string(value) then
    local converted = value + 0
    -- Arithmetic coercion turns a parsed negative zero into +0; restore the
    -- sign so numeric strings match `tonumber` and the Rust reference.
    if converted == 0 then
      local pos = 1
      local length = #value
      while pos <= length and __artex_is_space_byte(__rt_sbyte(value, pos)) do
        pos = pos + 1
      end
      if pos <= length and __rt_sbyte(value, pos) == 45 then
        converted = -converted
      end
    end
    return converted
  end
  __rt_error("'for' " .. what .. " must be a number", 0)
end

local function __artex_setlist(frame, a, b, c)
  -- 1. Defensive canonical-placement recheck.
  if not (a < b and c < b and a ~= c) then
    __artex_invalid("SETLIST operands")
  end
  -- 2. Ordered open-range guards (active, exact base, no underflow).
  __artex_check_open(frame, b)
  -- 3. Capture table and starting key, then validate key before mutation.
  local table_value = frame.regs[a + 1]
  local key_value = frame.regs[c + 1]
  if __rt_type(key_value) ~= "number"
      or key_value ~= key_value
      or key_value < 1
      or key_value ~= __rt_floor(key_value)
      or key_value - key_value ~= 0 then
    __artex_invalid("SETLIST base")
  end
  if __rt_type(table_value) ~= "table" then
    __rt_error("attempt to index a " .. __rt_type(table_value) .. " value", 0)
  end

  local count = frame.top - b
  local offset
  for offset = 0, count - 1 do
    local addr = b + offset
    local value = __artex_read_addr(frame, addr)
    table_value[key_value + offset] = value
    __artex_clear_addr(frame, addr)
  end
  frame.top = b
  frame.open_valid = false
end

local __artex_supported = {
  [0] = true,  -- MOVE
  [1] = true,  -- LOADK
  [2] = true,  -- LOADNIL
  [3] = true,  -- LOADBOOL
  [4] = true,  -- NEWTABLE
  [5] = true,  -- GETTABLE
  [6] = true,  -- SETTABLE
  [7] = true,  -- GETGLOBAL
  [8] = true,  -- SETGLOBAL
  [9] = true,  -- ADD
  [10] = true, -- SUB
  [11] = true, -- MUL
  [12] = true, -- DIV
  [13] = true, -- MOD
  [14] = true, -- POW
  [15] = true, -- CONCAT
  [16] = true, -- EQ
  [17] = true, -- NE
  [18] = true, -- LT
  [19] = true, -- LE
  [20] = true, -- UNM
  [21] = true, -- NOT
  [22] = true, -- LEN
  [23] = true, -- JMP
  [24] = true, -- JMPIF
  [25] = true, -- JMPIFNOT
  [29] = true, -- VARARG
  [36] = true, -- FORPREP
  [37] = true, -- FORLOOP
  [38] = true, -- SETLIST
}

local function __artex_exec_root(module, proto_index, fn, captures, args, nargs)
  if __rt_type(module) ~= "table" then
    __artex_invalid("runtime module is not loaded")
  end
  if __rt_type(proto_index) ~= "number"
      or proto_index ~= __rt_floor(proto_index)
      or proto_index < 0
      or proto_index >= module.nproto then
    __artex_invalid("prototype index out of range")
  end
  if __rt_type(args) ~= "table" or __rt_type(nargs) ~= "number"
      or nargs ~= __rt_floor(nargs) or nargs < 0 then
    __artex_invalid("invalid argument descriptor")
  end
  local frame = __artex_new_frame(module, proto_index, fn, captures, args, nargs)
  local proto = frame.proto
  local ops = proto.ops
  local as = proto.as
  local bs = proto.bs
  local cs = proto.cs

  while true do
    local pc = frame.pc
    if pc < 0 or pc >= proto.code_len then
      __artex_invalid("program counter out of range")
    end
    local index = pc + 1
    local op = ops[index]
    if not __artex_supported[op] then
      return {
        status = "unsupported",
        opcode = op,
        pc = pc,
        frame = frame,
      }
    end

    local a = as[index]
    local b = bs[index]
    local c = cs[index]
    local advance = 1

    -- Every supported non-consumer instruction expires an active range
    -- before executing. SETLIST is the only supported consumer and performs
    -- its own ordered guards; VARARG expires here and then arms its range.
    if op ~= 38 then
      __artex_expire_open(frame)
    end

    if op == 0 then -- MOVE
      frame.regs[a + 1] = frame.regs[b + 1]
    elseif op == 1 then -- LOADK
      local bx = b + c * 256
      frame.regs[a + 1] = module.constants[bx + 1]
    elseif op == 2 then -- LOADNIL
      for i = 0, b - 1 do
        frame.regs[a + i + 1] = nil
      end
    elseif op == 3 then -- LOADBOOL
      frame.regs[a + 1] = (b == 1)
      if c == 1 then
        advance = 2
      end
    elseif op == 7 then -- GETGLOBAL (dynamic getfenv(frame.fn)[key])
      local bx = b + c * 256
      local key = module.constants[bx + 1]
      local env = __rt_getfenv(frame.fn)
      frame.regs[a + 1] = env[key]
    elseif op == 8 then -- SETGLOBAL (dynamic getfenv(frame.fn)[key] = value)
      local bx = b + c * 256
      local key = module.constants[bx + 1]
      local env = __rt_getfenv(frame.fn)
      env[key] = frame.regs[a + 1]
    elseif op == 9 then -- ADD
      frame.regs[a + 1] = frame.regs[b + 1] + frame.regs[c + 1]
    elseif op == 10 then -- SUB
      frame.regs[a + 1] = frame.regs[b + 1] - frame.regs[c + 1]
    elseif op == 11 then -- MUL
      frame.regs[a + 1] = frame.regs[b + 1] * frame.regs[c + 1]
    elseif op == 12 then -- DIV
      frame.regs[a + 1] = frame.regs[b + 1] / frame.regs[c + 1]
    elseif op == 13 then -- MOD
      frame.regs[a + 1] = frame.regs[b + 1] % frame.regs[c + 1]
    elseif op == 14 then -- POW
      frame.regs[a + 1] = frame.regs[b + 1] ^ frame.regs[c + 1]
    elseif op == 15 then -- CONCAT
      frame.regs[a + 1] = frame.regs[b + 1] .. frame.regs[c + 1]
    elseif op == 16 then -- EQ
      frame.regs[a + 1] = (frame.regs[b + 1] == frame.regs[c + 1])
    elseif op == 17 then -- NE
      frame.regs[a + 1] = (frame.regs[b + 1] ~= frame.regs[c + 1])
    elseif op == 18 then -- LT
      frame.regs[a + 1] = (frame.regs[b + 1] < frame.regs[c + 1])
    elseif op == 19 then -- LE
      frame.regs[a + 1] = (frame.regs[b + 1] <= frame.regs[c + 1])
    elseif op == 20 then -- UNM
      frame.regs[a + 1] = -frame.regs[b + 1]
    elseif op == 21 then -- NOT
      frame.regs[a + 1] = not frame.regs[b + 1]
    elseif op == 22 then -- LEN
      frame.regs[a + 1] = #frame.regs[b + 1]
    elseif op == 4 then -- NEWTABLE
      frame.regs[a + 1] = {}
    elseif op == 5 then -- GETTABLE (host indexing, honors __index)
      frame.regs[a + 1] = frame.regs[b + 1][frame.regs[c + 1]]
    elseif op == 6 then -- SETTABLE (host assignment, honors __newindex)
      frame.regs[a + 1][frame.regs[b + 1]] = frame.regs[c + 1]
    elseif op == 23 then -- JMP
      local bx = b + c * 256
      local sbx = bx
      if sbx >= 32768 then
        sbx = sbx - 65536
      end
      advance = 1 + sbx
    elseif op == 24 then -- JMPIF
      if frame.regs[a + 1] then
        local bx = b + c * 256
        local sbx = bx
        if sbx >= 32768 then
          sbx = sbx - 65536
        end
        advance = 1 + sbx
      end
    elseif op == 25 then -- JMPIFNOT
      if not frame.regs[a + 1] then
        local bx = b + c * 256
        local sbx = bx
        if sbx >= 32768 then
          sbx = sbx - 65536
        end
        advance = 1 + sbx
      end
    elseif op == 29 then -- VARARG (pure producer)
      local count
      if b == 0 then
        count = frame.nvarargs
      elseif b == 1 then
        count = 0
      else
        count = b - 1
      end
      local varargs = frame.varargs
      local offset
      for offset = 0, count - 1 do
        local value = nil
        if varargs ~= nil then
          value = varargs[offset + 1]
        end
        __artex_write_addr(frame, a + offset, value)
      end
      __artex_arm_open(frame, a, count)
    elseif op == 36 then -- FORPREP
      local init = __artex_for_number(frame.regs[a + 1], "initial value")
      frame.regs[a + 1] = init
      local limit = __artex_for_number(frame.regs[a + 2], "limit")
      frame.regs[a + 2] = limit
      local step = __artex_for_number(frame.regs[a + 3], "step")
      frame.regs[a + 3] = step
      local initial_ok
      if step > 0 then
        initial_ok = init <= limit
      else
        initial_ok = limit <= init
      end
      if not initial_ok then
        local bx = b + c * 256
        local sbx = bx
        if sbx >= 32768 then
          sbx = sbx - 65536
        end
        advance = 1 + sbx
      end
    elseif op == 37 then -- FORLOOP
      local step = frame.regs[a + 3]
      local next_index = frame.regs[a + 1] + step
      frame.regs[a + 1] = next_index
      local limit = frame.regs[a + 2]
      local continue_loop
      if step > 0 then
        continue_loop = next_index <= limit
      else
        continue_loop = limit <= next_index
      end
      if continue_loop then
        local bx = b + c * 256
        local sbx = bx
        if sbx >= 32768 then
          sbx = sbx - 65536
        end
        advance = 1 + sbx
      end
    elseif op == 38 then -- SETLIST (open consumer)
      __artex_setlist(frame, a, b, c)
    end

    frame.pc = pc + advance
  end
end

local function __artex_format_opcode(op)
  local digits = "0123456789ABCDEF"
  if op < 0 or op > 255 then
    return "??"
  end
  local hi = __rt_floor(op / 16)
  local lo = op - hi * 16
  return "0x" .. __rt_ssub(digits, hi + 1, hi + 1) .. __rt_ssub(digits, lo + 1, lo + 1)
end

-- Root VM function factory (native code -> VM closure). Its host closure
-- environment is the single environment source of truth for getfenv/setfenv.
local function __artex_make(proto_index, captures, env)
  local module = __artex_module()
  if __rt_type(proto_index) ~= "number" or proto_index ~= __rt_floor(proto_index) then
    __artex_fail("invalid prototype index")
  end
  if proto_index < 0 or proto_index >= module.nproto or not module.root_set[proto_index + 1] then
    __artex_fail("invalid root prototype index")
  end
  if __rt_type(captures) ~= "table" then
    __artex_invalid("captures must be a table")
  end
  if __rt_type(env) ~= "table" then
    __artex_invalid("environment must be a table")
  end
  local proto = module.prototypes[proto_index + 1]
  for i = 1, proto.nupvalues do
    if __rt_type(captures[i]) ~= "table" then
      __artex_invalid("capture must be a cell table")
    end
  end

  local descriptor = {
    module = module,
    proto_index = proto_index,
    captures = captures,
  }
  local fn
  fn = function(...)
    local current = __artex_registry[fn]
    if current == nil or current ~= descriptor then
      __artex_fail("invalid VM closure descriptor")
    end
    local args = { ... }
    local nargs = __rt_select("#", ...)
    local result = __artex_exec_root(
      descriptor.module,
      descriptor.proto_index,
      fn,
      descriptor.captures,
      args,
      nargs
    )
    if result.status == "unsupported" then
      __artex_fail(
        "unsupported opcode "
          .. __artex_format_opcode(result.opcode)
          .. " at pc "
          .. result.pc
          .. " in prototype "
          .. descriptor.proto_index
      )
    end
    __artex_fail("internal execution status")
  end
  __artex_registry[fn] = descriptor
  __rt_setfenv(fn, env)
  return fn
end

-- Test/development namespace for exercising the standalone template without
-- AST lowering or pipeline integration. Runtime internals never depend on it.
local __artex = {
  load = __artex_load,
  module = __artex_module,
  make = __artex_make,
  exec_root = __artex_exec_root,
  format_opcode = __artex_format_opcode,
  new_frame = __artex_new_frame,
  read_reg = __artex_read_reg,
  write_reg = __artex_write_reg,
  read_addr = __artex_read_addr,
  write_addr = __artex_write_addr,
  clear_addr = __artex_clear_addr,
  expire_open = __artex_expire_open,
  arm_open = __artex_arm_open,
  check_open = __artex_check_open,
  consume_open = __artex_consume_open,
  setlist = __artex_setlist,
  supported = __artex_supported,
}
