-- Client state, with no editor calls: the chat list, each loaded chat's
-- messages (deduplicated by platform message id, oldest first), pending sends,
-- unread counts and mutes. The views render from it; a merge says how the
-- history changed so a view can redraw only that.

local M = {}

local State = {}
State.__index = State

--- The key of a chat: connector id and chat id.
function M.key(connector_id, chat_id)
  return connector_id .. "/" .. chat_id
end

function M.key_of(item)
  return M.key(item.connector_id, item.chat_id)
end

function M.new()
  return setmetatable({
    chats = {}, -- most recently active first
    by_key = {},
    histories = {},
    pending = {}, -- key -> list of pending sends, oldest first
    unread = {},
    mutes = {},
    open = nil,
  }, State)
end

local function preview(message)
  if message.deleted then
    return "(deleted)"
  end
  if message.text and message.text ~= "" then
    return (message.text:gsub("%s+", " "))
  end
  if message.attachments and #message.attachments > 0 then
    return "[" .. (message.attachments[1].kind or "file") .. "]"
  end
  return ""
end

--- Replace the chat list with the core's (most recent first).
function State:set_chats(chats)
  self.chats = {}
  self.by_key = {}
  for _, chat in ipairs(chats) do
    local key = M.key_of(chat)
    chat.key = key
    self.chats[#self.chats + 1] = chat
    self.by_key[key] = chat
  end
end

--- Note a message's chat as active: add it when unknown (no title yet) and move
--- it to the top. Returns whether the chat was new.
function State:touch_chat(message)
  local key = M.key_of(message)
  local chat = self.by_key[key]
  local created = chat == nil
  if created then
    chat = {
      key = key,
      connector_id = message.connector_id,
      chat_id = message.chat_id,
      platform = message.platform,
      last_message_ts = 0,
      last_message_preview = "",
    }
    self.by_key[key] = chat
  else
    for i, c in ipairs(self.chats) do
      if c == chat then
        table.remove(self.chats, i)
        break
      end
    end
  end
  if (message.timestamp_ms or 0) >= (chat.last_message_ts or 0) then
    chat.last_message_ts = message.timestamp_ms
    chat.last_message_preview = preview(message)
  end
  table.insert(self.chats, 1, chat)
  return created
end

--- A chat's history, created empty (not loaded) on first use.
function State:history(key)
  local history = self.histories[key]
  if not history then
    history = { list = {}, by_id = {}, loaded = false, oldest_reached = false, loading = false }
    self.histories[key] = history
  end
  return history
end

local function by_time(a, b)
  return (a.timestamp_ms or 0) < (b.timestamp_ms or 0)
end

--- Merge `messages` into a chat's history. Returns how it changed:
---   appended  = new messages after every known one, oldest first
---   prepended = new messages before every known one, oldest first
---   updated   = known messages that changed (edits, deletes)
---   inserted  = true when a new message landed between known ones (redraw all)
function State:merge(key, messages)
  local history = self:history(key)
  local list = history.list
  local first, last = list[1], list[#list]
  local result = { appended = {}, prepended = {}, updated = {}, inserted = false }
  for _, message in ipairs(messages) do
    message.key = key
    local id = message.platform_message_id
    local known = history.by_id[id]
    if known then
      if not vim.deep_equal(known, message) then
        for i, m in ipairs(list) do
          if m == known then
            list[i] = message
            break
          end
        end
        history.by_id[id] = message
        result.updated[#result.updated + 1] = message
      end
    else
      history.by_id[id] = message
      local ts = message.timestamp_ms or 0
      if not last or ts >= (last.timestamp_ms or 0) then
        result.appended[#result.appended + 1] = message
      elseif ts < (first.timestamp_ms or 0) then
        result.prepended[#result.prepended + 1] = message
      else
        result.inserted = true
        list[#list + 1] = message
      end
    end
  end
  table.sort(result.appended, by_time)
  table.sort(result.prepended, by_time)
  for i, message in ipairs(result.prepended) do
    table.insert(list, i, message)
  end
  for _, message in ipairs(result.appended) do
    list[#list + 1] = message
  end
  if result.inserted then
    table.sort(list, by_time)
  end
  return result
end

--- A message the live stream delivered. Returns { key, created, merge } where
--- `merge` is nil when the chat's history is not loaded (it is fetched whole
--- when opened).
function State:on_live(message)
  local key = M.key_of(message)
  local created = self:touch_chat(message)
  if message.direction == "incoming" and key ~= self.open and not message.deleted and not message.edited then
    self.unread[key] = (self.unread[key] or 0) + 1
  end
  local merge
  local history = self.histories[key]
  if history and history.loaded then
    merge = self:merge(key, { message })
  end
  return { key = key, created = created, merge = merge }
end

function State:open_chat(key)
  self.open = key
  self.unread[key] = nil
end

function State:oldest_ts(key)
  local history = self.histories[key]
  local first = history and history.list[1]
  return first and first.timestamp_ms or nil
end

function State:message(key, id)
  local history = self.histories[key]
  return history and history.by_id[id] or nil
end

function State:add_pending(key, pending)
  pending.key = key
  self.pending[key] = self.pending[key] or {}
  table.insert(self.pending[key], pending)
end

function State:remove_pending(ref)
  for _, list in pairs(self.pending) do
    for i, pending in ipairs(list) do
      if pending.ref == ref then
        table.remove(list, i)
        return pending
      end
    end
  end
end

function State:find_pending(ref)
  for _, list in pairs(self.pending) do
    for _, pending in ipairs(list) do
      if pending.ref == ref then
        return pending
      end
    end
  end
end

function State:pendings(key)
  return self.pending[key] or {}
end

function State:toggle_mute(key)
  if self.mutes[key] then
    self.mutes[key] = nil
    return false
  end
  self.mutes[key] = true
  return true
end

--- The chat whose title (or id) best matches `query`: an exact title first,
--- then the first containing it, case-insensitively.
function State:find_chat(query)
  local q = query:lower()
  local contains
  for _, chat in ipairs(self.chats) do
    local name = (chat.title or chat.chat_id):lower()
    if name == q then
      return chat
    end
    if not contains and (name:find(q, 1, true) or chat.chat_id:lower():find(q, 1, true)) then
      contains = chat
    end
  end
  return contains
end

M.State = State

return M
