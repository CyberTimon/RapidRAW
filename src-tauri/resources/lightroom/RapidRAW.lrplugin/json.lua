local json = {}

local escapes = {
  ['"'] = '\\"',
  ['\\'] = '\\\\',
  ['\b'] = '\\b',
  ['\f'] = '\\f',
  ['\n'] = '\\n',
  ['\r'] = '\\r',
  ['\t'] = '\\t',
}

local unescapes = {
  ['"'] = '"',
  ['\\'] = '\\',
  ['/'] = '/',
  b = '\b',
  f = '\f',
  n = '\n',
  r = '\r',
  t = '\t',
}

local function encodeString(value)
  local escaped = value:gsub('[%c"\\]', function(c)
    return escapes[c] or string.format('\\u%04x', c:byte())
  end)
  return '"' .. escaped .. '"'
end

local function isArray(value)
  local count = 0
  for key in pairs(value) do
    if type(key) ~= 'number' or key < 1 or math.floor(key) ~= key then
      return false
    end
    count = count + 1
  end
  return count == #value
end

local encodeValue

local function encodeTable(value)
  local parts = {}
  if isArray(value) then
    for i = 1, #value do
      parts[#parts + 1] = encodeValue(value[i])
    end
    return '[' .. table.concat(parts, ',') .. ']'
  end
  local keys = {}
  for key in pairs(value) do
    if type(key) ~= 'string' then
      error('JSON object keys must be strings', 0)
    end
    keys[#keys + 1] = key
  end
  table.sort(keys)
  for _, key in ipairs(keys) do
    parts[#parts + 1] = encodeString(key) .. ':' .. encodeValue(value[key])
  end
  return '{' .. table.concat(parts, ',') .. '}'
end

encodeValue = function(value)
  local kind = type(value)
  if kind == 'nil' then
    return 'null'
  elseif kind == 'boolean' then
    return value and 'true' or 'false'
  elseif kind == 'number' then
    if value ~= value or value == math.huge or value == -math.huge then
      return 'null'
    end
    if math.floor(value) == value and math.abs(value) < 1e15 then
      return string.format('%d', value)
    end
    return string.format('%.14g', value)
  elseif kind == 'string' then
    return encodeString(value)
  elseif kind == 'table' then
    return encodeTable(value)
  end
  error('Cannot encode a ' .. kind .. ' as JSON', 0)
end

local function fail(position, message)
  error(string.format('Invalid JSON at character %d: %s', position, message), 0)
end

local function skip(text, position)
  local _, last = text:find('^[ \n\r\t]*', position)
  return last + 1
end

local function utf8Char(code)
  if code < 0x80 then
    return string.char(code)
  elseif code < 0x800 then
    return string.char(0xC0 + math.floor(code / 0x40), 0x80 + code % 0x40)
  elseif code < 0x10000 then
    return string.char(
      0xE0 + math.floor(code / 0x1000),
      0x80 + math.floor(code / 0x40) % 0x40,
      0x80 + code % 0x40
    )
  end
  return string.char(
    0xF0 + math.floor(code / 0x40000),
    0x80 + math.floor(code / 0x1000) % 0x40,
    0x80 + math.floor(code / 0x40) % 0x40,
    0x80 + code % 0x40
  )
end

local decodeValue

local function decodeString(text, position)
  local parts = {}
  local i = position + 1
  while true do
    local c = text:sub(i, i)
    if c == '' then
      fail(i, 'unterminated string')
    elseif c == '"' then
      return table.concat(parts), i + 1
    elseif c == '\\' then
      local e = text:sub(i + 1, i + 1)
      if unescapes[e] then
        parts[#parts + 1] = unescapes[e]
        i = i + 2
      elseif e == 'u' then
        local hex = text:sub(i + 2, i + 5)
        local code = #hex == 4 and tonumber(hex, 16)
        if not code then
          fail(i, 'bad unicode escape')
        end
        i = i + 6
        if code >= 0xD800 and code <= 0xDBFF and text:sub(i, i + 1) == '\\u' then
          local low = tonumber(text:sub(i + 2, i + 5), 16)
          if low and low >= 0xDC00 and low <= 0xDFFF then
            code = 0x10000 + (code - 0xD800) * 0x400 + (low - 0xDC00)
            i = i + 6
          end
        end
        parts[#parts + 1] = utf8Char(code)
      else
        fail(i, 'bad escape')
      end
    else
      local stop = text:find('["\\]', i)
      if not stop then
        fail(i, 'unterminated string')
      end
      parts[#parts + 1] = text:sub(i, stop - 1)
      i = stop
    end
  end
end

local function decodeNumber(text, position)
  local number = text:match('^-?%d+%.?%d*[eE]?[-+]?%d*', position)
  local value = number and tonumber(number)
  if not value then
    fail(position, 'unexpected character')
  end
  return value, position + #number
end

local function decodeArray(text, position)
  local result = {}
  local count = 0
  position = skip(text, position + 1)
  if text:sub(position, position) == ']' then
    return result, position + 1
  end
  while true do
    local value
    value, position = decodeValue(text, position)
    count = count + 1
    result[count] = value
    position = skip(text, position)
    local c = text:sub(position, position)
    if c == ']' then
      return result, position + 1
    elseif c ~= ',' then
      fail(position, "expected ',' or ']'")
    end
    position = skip(text, position + 1)
  end
end

local function decodeObject(text, position)
  local result = {}
  position = skip(text, position + 1)
  if text:sub(position, position) == '}' then
    return result, position + 1
  end
  while true do
    if text:sub(position, position) ~= '"' then
      fail(position, 'expected a key')
    end
    local key
    key, position = decodeString(text, position)
    position = skip(text, position)
    if text:sub(position, position) ~= ':' then
      fail(position, "expected ':'")
    end
    local value
    value, position = decodeValue(text, position + 1)
    result[key] = value
    position = skip(text, position)
    local c = text:sub(position, position)
    if c == '}' then
      return result, position + 1
    elseif c ~= ',' then
      fail(position, "expected ',' or '}'")
    end
    position = skip(text, position + 1)
  end
end

decodeValue = function(text, position)
  position = skip(text, position)
  local c = text:sub(position, position)
  if c == '{' then
    return decodeObject(text, position)
  elseif c == '[' then
    return decodeArray(text, position)
  elseif c == '"' then
    return decodeString(text, position)
  elseif text:sub(position, position + 3) == 'true' then
    return true, position + 4
  elseif text:sub(position, position + 4) == 'false' then
    return false, position + 5
  elseif text:sub(position, position + 3) == 'null' then
    return nil, position + 4
  end
  return decodeNumber(text, position)
end

function json.encode(value)
  return encodeValue(value)
end

function json.decode(text)
  if type(text) ~= 'string' then
    error('JSON text expected', 0)
  end
  if text:sub(1, 3) == '\239\187\191' then
    text = text:sub(4)
  end
  local value, position = decodeValue(text, 1)
  position = skip(text, position)
  if position <= #text then
    fail(position, 'unexpected trailing data')
  end
  return value
end

return json
