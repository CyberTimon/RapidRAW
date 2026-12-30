local LrApplication = import 'LrApplication'
local LrDialogs = import 'LrDialogs'
local LrFileUtils = import 'LrFileUtils'
local LrLogger = import 'LrLogger'
local LrPathUtils = import 'LrPathUtils'
local LrPrefs = import 'LrPrefs'
local LrTasks = import 'LrTasks'

local json = require 'json'

local logger = LrLogger('RapidRAWSync')
logger:enable('logfile')

local CHANGES_FILE = 'RapidRAW-changes.json'
local CHANGES_FORMAT = 'rapidraw.lightroom.changes'
local ACK_FORMAT = 'rapidraw.lightroom.ack'
local FORMAT_VERSION = 1
local POLL_SECONDS = 30
local WRITE_TIMEOUT = 30
local CAPTURE_TOLERANCE = 26 * 60 * 60
local ACTION_NAME = 'Sync from RapidRAW'
local SEPARATOR = '\31'
local COLOR_LABELS = {
  red = true,
  yellow = true,
  green = true,
  blue = true,
  purple = true,
  none = true,
}

math.randomseed(os.time())

local Sync = {
  polling = false,
  running = false,
}

local function bridgeFolder(catalog)
  local path = catalog:getPath()
  if not path then
    return nil
  end
  return LrPathUtils.removeExtension(path) .. '.rapidraw'
end

local function pathKey(path)
  return table.concat(path, SEPARATOR)
end

local function isPath(value)
  return type(value) == 'table' and #value > 0
end

local function writeFile(path, text)
  local temp = path .. '.tmp'
  local file, problem = io.open(temp, 'wb')
  if not file then
    return false, problem
  end
  file:write(text)
  file:close()
  if LrFileUtils.exists(path) then
    LrFileUtils.delete(path)
  end
  local moved, moveProblem = LrTasks.pcall(LrFileUtils.move, temp, path)
  if not moved or not LrFileUtils.exists(path) then
    return false, moveProblem or 'could not move ' .. temp
  end
  return true
end

local function release(folder, claimed)
  local changes = LrPathUtils.child(folder, CHANGES_FILE)
  if LrFileUtils.exists(changes) then
    LrFileUtils.delete(claimed)
  else
    LrTasks.pcall(LrFileUtils.move, claimed, changes)
  end
end

local function claim(folder)
  local changes = LrPathUtils.child(folder, CHANGES_FILE)
  if not LrFileUtils.exists(changes) then
    return nil
  end
  local name = string.format('RapidRAW-applying-%d-%06d.json', os.time(), math.random(0, 999999))
  local claimed = LrPathUtils.child(folder, name)
  local moved = LrTasks.pcall(LrFileUtils.move, changes, claimed)
  if not moved or not LrFileUtils.exists(claimed) then
    return nil
  end
  local parsed, data = pcall(json.decode, LrFileUtils.readFile(claimed) or '')
  if not parsed or type(data) ~= 'table' or data.format ~= CHANGES_FORMAT then
    logger:warn('Skipping an unreadable change file: ' .. tostring(data))
    LrFileUtils.delete(claimed)
    return nil
  end
  if (tonumber(data.version) or 0) > FORMAT_VERSION then
    release(folder, claimed)
    return nil, nil, 'newer'
  end
  if type(data.batch) ~= 'string' or data.batch == '' then
    LrFileUtils.delete(claimed)
    return nil
  end
  return data, claimed
end

local function parseTime(text)
  if type(text) ~= 'string' then
    return nil
  end
  local y, mo, d, h, mi, s = text:match('^(%d%d%d%d)-(%d%d)-(%d%d)T(%d%d):(%d%d):(%d%d)')
  if not y then
    return nil
  end
  return os.time {
    year = tonumber(y),
    month = tonumber(mo),
    day = tonumber(d),
    hour = tonumber(h),
    min = tonumber(mi),
    sec = tonumber(s),
  }
end

local function capturedNear(photo, expected)
  local wanted = parseTime(expected)
  if not wanted then
    return true
  end
  local taken = parseTime(photo:getRawMetadata('dateTimeOriginalISO8601'))
  if not taken then
    return true
  end
  return math.abs(taken - wanted) <= CAPTURE_TOLERANCE
end

local function findPhoto(catalog, entry)
  if type(entry.path) ~= 'string' or entry.path == '' then
    return nil, 'missing'
  end
  local photo = catalog:findPhotoByPath(entry.path)
  if not photo then
    return nil, 'missing'
  end
  if not capturedNear(photo, entry.captureTime) then
    return nil, 'mismatch'
  end
  return photo
end

local function objectKey(object)
  return object.localIdentifier or object
end

local function namedKeyword(list, name)
  local lower = string.lower(name)
  for _, keyword in ipairs(list or {}) do
    if string.lower(keyword:getName()) == lower then
      return keyword
    end
  end
  return nil
end

local function findKeyword(catalog, path)
  local keyword = nil
  for _, name in ipairs(path) do
    local list
    if keyword then
      list = keyword:getChildren()
    else
      list = catalog:getKeywords()
    end
    keyword = namedKeyword(list, name)
    if not keyword then
      return nil
    end
  end
  return keyword
end

local function ensureKeyword(catalog, path, cache, info)
  local parent = nil
  local prefix = {}
  for depth, name in ipairs(path) do
    prefix[depth] = name
    local key = pathKey(prefix)
    local keyword = cache[key]
    if not keyword then
      local list
      if parent then
        list = parent:getChildren()
      else
        list = catalog:getKeywords()
      end
      keyword = namedKeyword(list, name)
      if not keyword then
        local attributes = info[key]
        local synonyms = (attributes and attributes.synonyms) or {}
        local exported = not (attributes and attributes.includeOnExport == false)
        keyword = catalog:createKeyword(name, synonyms, exported, parent, true)
      end
      if not keyword then
        return nil
      end
      cache[key] = keyword
    end
    parent = keyword
  end
  return parent
end

local function namedCollection(list, name, wantSet)
  for _, item in ipairs(list or {}) do
    local smart = (not wantSet) and item.isSmartCollection and item:isSmartCollection()
    if item:getName() == name and not smart then
      return item
    end
  end
  return nil
end

local function findCollection(catalog, path)
  if not isPath(path) then
    return nil
  end
  local parent = catalog
  for depth = 1, #path - 1 do
    parent = namedCollection(parent:getChildCollectionSets(), path[depth], true)
    if not parent then
      return nil
    end
  end
  return namedCollection(parent:getChildCollections(), path[#path], false)
end

local function ensureSet(catalog, path, depth, cache)
  local parent = nil
  local prefix = {}
  for i = 1, depth do
    prefix[i] = path[i]
    local key = 'set' .. SEPARATOR .. pathKey(prefix)
    local set = cache[key]
    if not set then
      set = catalog:createCollectionSet(path[i], parent, true)
      if not set then
        return nil, false
      end
      cache[key] = set
    end
    parent = set
  end
  return parent, true
end

local function sameObject(a, b)
  if a == nil or b == nil then
    return a == b
  end
  return objectKey(a) == objectKey(b)
end

local function ensureCollection(catalog, change, cache)
  local path = change.path
  if not isPath(path) then
    return nil
  end
  local key = 'collection' .. SEPARATOR .. pathKey(path)
  if cache[key] then
    return cache[key]
  end
  local parent, ok = ensureSet(catalog, path, #path - 1, cache)
  if not ok then
    return nil
  end
  local collection = nil
  if isPath(change.previousPath) then
    collection = findCollection(catalog, change.previousPath)
    if collection then
      if not sameObject(collection:getParent(), parent) then
        collection:setParent(parent)
      end
      if collection:getName() ~= path[#path] then
        collection:setName(path[#path])
      end
    end
  end
  if not collection then
    collection = catalog:createCollection(path[#path], parent, true)
  end
  cache[key] = collection
  return collection
end

local function applyLabel(photo, label)
  if COLOR_LABELS[label] then
    local current = photo:getRawMetadata('colorNameForLabel')
    if current == nil or current == '' then
      current = 'none'
    end
    if current ~= label then
      photo:setRawMetadata('colorNameForLabel', label)
      return true
    end
  elseif photo:getFormattedMetadata('label') ~= label then
    photo:setRawMetadata('label', label)
    return true
  end
  return false
end

local function applyPhoto(catalog, photo, entry, cache)
  local changed = false
  if type(entry.rating) == 'number' then
    local current = photo:getRawMetadata('rating') or 0
    if current ~= entry.rating then
      if entry.rating > 0 then
        photo:setRawMetadata('rating', entry.rating)
      else
        photo:setRawMetadata('rating', nil)
      end
      changed = true
    end
  end
  if type(entry.pick) == 'number' then
    local current = photo:getRawMetadata('pickStatus') or 0
    if current ~= entry.pick then
      photo:setRawMetadata('pickStatus', entry.pick)
      changed = true
    end
  end
  if type(entry.label) == 'string' and applyLabel(photo, entry.label) then
    changed = true
  end
  local present = {}
  for _, keyword in ipairs(photo:getRawMetadata('keywords') or {}) do
    present[objectKey(keyword)] = true
  end
  for _, path in ipairs(entry.keywordsRemove or {}) do
    local keyword = isPath(path) and findKeyword(catalog, path)
    if keyword and present[objectKey(keyword)] then
      photo:removeKeyword(keyword)
      changed = true
    end
  end
  for _, path in ipairs(entry.keywordsAdd or {}) do
    if isPath(path) then
      local keyword = cache[pathKey(path)] or findKeyword(catalog, path)
      if keyword and not present[objectKey(keyword)] then
        photo:addKeyword(keyword)
        changed = true
      end
    end
  end
  return changed
end

local function applyAlbum(catalog, change, photos, collection)
  if change.deleted then
    collection = findCollection(catalog, change.path)
    if not collection then
      return 'applied'
    end
  end
  if not collection then
    return 'failed'
  end
  local add, remove = {}, {}
  for _, id in ipairs(change.add or {}) do
    if photos[id] then
      add[#add + 1] = photos[id]
    end
  end
  for _, id in ipairs(change.remove or {}) do
    if photos[id] then
      remove[#remove + 1] = photos[id]
    end
  end
  if #remove > 0 then
    collection:removePhotos(remove)
  end
  if #add > 0 then
    collection:addPhotos(add)
  end
  local identifier = collection.localIdentifier
  if change.deleted and collection.delete and #collection:getPhotos() == 0 then
    collection:delete()
    identifier = nil
  end
  return 'applied', identifier
end

local function idText(value)
  if value == nil then
    return nil
  end
  return tostring(value)
end

local function apply(catalog, data)
  local photos = {}
  local resolved = {}
  for _, entry in ipairs(data.photos or {}) do
    if type(entry) == 'table' and type(entry.id) == 'string' then
      local photo, status = findPhoto(catalog, entry)
      resolved[entry.id] = photo
      photos[#photos + 1] = {
        entry = entry,
        photo = photo,
        status = photo and 'applied' or status,
      }
    end
  end
  local info = {}
  for _, item in ipairs(data.keywords or {}) do
    if type(item) == 'table' and isPath(item.path) then
      info[pathKey(item.path)] = item
    end
  end
  local albums = {}
  for _, change in ipairs(data.albums or {}) do
    if type(change) == 'table' and type(change.id) == 'string' then
      albums[#albums + 1] = { change = change, status = 'failed' }
    end
  end

  local cache = {}
  local prepared = catalog:withWriteAccessDo(ACTION_NAME, function()
    for _, item in ipairs(photos) do
      if item.photo then
        for _, path in ipairs(item.entry.keywordsAdd or {}) do
          if isPath(path) then
            local ok, problem = pcall(ensureKeyword, catalog, path, cache, info)
            if not ok then
              item.status = 'failed'
              item.message = tostring(problem)
            end
          end
        end
      end
    end
    for _, album in ipairs(albums) do
      if not album.change.deleted then
        local ok, collection = pcall(ensureCollection, catalog, album.change, cache)
        if ok then
          album.collection = collection
        else
          album.message = tostring(collection)
        end
      end
    end
  end, { timeout = WRITE_TIMEOUT })
  if prepared == 'aborted' then
    return nil
  end

  local summary = { photos = 0, albums = 0, missing = 0, failed = 0 }
  local written = catalog:withWriteAccessDo(ACTION_NAME, function()
    for _, item in ipairs(photos) do
      if item.photo and item.status == 'applied' then
        local ok, changed = pcall(applyPhoto, catalog, item.photo, item.entry, cache)
        if not ok then
          item.status = 'failed'
          item.message = tostring(changed)
        elseif changed then
          summary.photos = summary.photos + 1
        end
      end
    end
    for _, album in ipairs(albums) do
      local ok, status, identifier = pcall(applyAlbum, catalog, album.change, resolved, album.collection)
      if ok then
        album.status = status
        album.identifier = identifier
        if status == 'applied' then
          summary.albums = summary.albums + 1
        end
      else
        album.message = tostring(status)
      end
    end
  end, { timeout = WRITE_TIMEOUT })
  if written == 'aborted' then
    return nil
  end

  local ack = {
    format = ACK_FORMAT,
    version = FORMAT_VERSION,
    batch = data.batch,
    photos = {},
    albums = {},
  }
  for _, item in ipairs(photos) do
    if item.status == 'missing' or item.status == 'mismatch' then
      summary.missing = summary.missing + 1
    elseif item.status == 'failed' then
      summary.failed = summary.failed + 1
    end
    ack.photos[#ack.photos + 1] = {
      id = item.entry.id,
      status = item.status,
      lrId = item.photo and idText(item.photo.localIdentifier) or nil,
      message = item.message,
    }
  end
  for _, album in ipairs(albums) do
    if album.status ~= 'applied' then
      summary.failed = summary.failed + 1
    end
    ack.albums[#ack.albums + 1] = {
      id = album.change.id,
      status = album.status,
      lrId = idText(album.identifier),
      message = album.message,
    }
  end
  return ack, summary
end

local function runOnce()
  local catalog = LrApplication.activeCatalog()
  local folder = catalog and bridgeFolder(catalog)
  if not folder or not LrFileUtils.exists(folder) then
    return { idle = true }
  end
  local data, claimed, problem = claim(folder)
  if not data then
    return { idle = true, problem = problem }
  end
  local ack, summary = apply(catalog, data)
  if not ack then
    release(folder, claimed)
    return { busy = true }
  end
  ack.changes = LrPathUtils.leafName(claimed)
  local safeBatch = data.batch:gsub('[^%w%._%-]', '_')
  local target = LrPathUtils.child(folder, 'RapidRAW-ack-' .. safeBatch .. '.json')
  local ok, writeProblem = writeFile(target, json.encode(ack))
  if not ok then
    error('Could not write ' .. target .. ': ' .. tostring(writeProblem), 0)
  end
  return summary
end

local function plural(count, one, many)
  if count == 1 then
    return '1 ' .. one
  end
  return tostring(count) .. ' ' .. many
end

local function describe(result)
  if result.problem == 'newer' then
    return 'This version of the RapidRAW plug-in is too old for the changes RapidRAW sent. Install the plug-in again from RapidRAW.'
  elseif result.busy then
    return 'Lightroom was busy. RapidRAW changes will be applied on the next sync.'
  elseif result.idle then
    return 'No changes from RapidRAW.'
  end
  local parts = {
    plural(result.photos or 0, 'photo updated', 'photos updated'),
    plural(result.albums or 0, 'collection updated', 'collections updated'),
  }
  if (result.missing or 0) > 0 then
    parts[#parts + 1] = plural(result.missing, 'photo not in this catalog', 'photos not in this catalog')
  end
  if (result.failed or 0) > 0 then
    parts[#parts + 1] = plural(result.failed, 'change failed', 'changes failed')
  end
  return table.concat(parts, ' · ')
end

function Sync.run(interactive)
  if Sync.running then
    return nil
  end
  Sync.running = true
  local ok, result = LrTasks.pcall(runOnce)
  Sync.running = false
  if not ok then
    logger:error('Sync from RapidRAW failed: ' .. tostring(result))
    if interactive then
      LrDialogs.message('RapidRAW', tostring(result), 'critical')
    end
    return nil
  end
  if interactive then
    local message = describe(result)
    if LrDialogs.showBezel then
      LrDialogs.showBezel(message)
    else
      LrDialogs.message('RapidRAW', message, 'info')
    end
  end
  return result
end

function Sync.startPolling()
  if Sync.polling then
    return
  end
  Sync.polling = true
  LrTasks.startAsyncTask(function()
    while Sync.polling do
      local prefs = LrPrefs.prefsForPlugin()
      if prefs.autoSync ~= false then
        Sync.run(false)
      end
      LrTasks.sleep(POLL_SECONDS)
    end
  end)
end

function Sync.stopPolling()
  Sync.polling = false
end

return Sync
