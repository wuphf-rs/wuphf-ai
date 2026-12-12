-- The :Wuphf tab: chat list, history and compose, one sidecar session behind
-- them, and the state they render. Routes the sidecar's pushes and the views'
-- actions; renders the smallest part of a view that changed.

local ui = require("nvim-ui")
local config = require("wuphf.config")
local echo = require("wuphf.echo")
local highlights = require("wuphf.highlights")
local media = require("wuphf.media")
local notify = require("wuphf.notify")
local render = require("wuphf.render")
local rpc = require("wuphf.rpc")
local statemod = require("wuphf.state")
local store = require("wuphf.store")
local chats_view = require("wuphf.ui.chats")
local compose_view = require("wuphf.ui.compose")
local history_view = require("wuphf.ui.history")

local Spinner = ui.Spinner

local M = {}

--- The open tab, if any.
M.instance = nil

local Tab = {}
Tab.__index = Tab

local function now_ms()
  return os.time() * 1000
end

local function err(message)
  vim.notify("wuphf: " .. message, vim.log.levels.ERROR)
end

--- Open the tab (or go to it), optionally opening a chat matching `query`.
function M.open(query)
  local tab = M.instance
  if tab and tab:is_valid() then
    vim.api.nvim_set_current_win(tab.chats.win)
  else
    tab = Tab.new()
    if not tab then
      return
    end
  end
  if query and query ~= "" then
    tab:open_query(query)
  end
  return tab
end

function Tab.new()
  local opts = config.get()
  local self = setmetatable({
    state = statemod.new(),
    hl = highlights.setup(),
    follow = opts.history.follow,
    connection = { state = "connecting" },
    was_connected = false,
    reply = nil, -- { key, id }
    attachments = {}, -- file paths for the next send
    closing = false,
    queued_query = nil,
  }, Tab)
  self.state.mutes = store.load().mutes or {}

  local session, start_err = rpc.start({
    message = function(message)
      self:on_message(message)
    end,
    connection = function(connection)
      self:on_connection(connection)
    end,
    progress = function(progress)
      self:on_progress(progress)
    end,
    exit = function(code, stderr)
      self:on_exit(code, stderr)
    end,
  })
  if not session then
    err(start_err)
    return nil
  end
  self.session = session
  M.instance = self

  self.chats = chats_view.create(self)
  self.history = history_view.create(self, self.chats.win)
  self.compose = compose_view.create(self, self.history.win)
  vim.api.nvim_win_set_width(self.chats.win, opts.layout.chats_width)
  self.tabpage = vim.api.nvim_win_get_tabpage(self.chats.win)
  notify.track_focus()
  self:update_winbars()
  vim.api.nvim_set_current_win(self.chats.win)

  session:handshake(function(handshake_err)
    if handshake_err then
      err(handshake_err)
      self:close()
      return
    end
    self:refresh_chats()
  end)
  return self
end

function Tab:is_valid()
  return not self.closing and self.chats:is_valid() and self.history:is_valid() and self.compose:is_valid()
end

function Tab:call(method, params, callback)
  if not self.session then
    return callback("the sidecar is not running")
  end
  self.session:call(method, params, callback)
end

-- Components ---------------------------------------------------------------

function Tab:render_ctx()
  local opts = config.get()
  return {
    hl = self.hl,
    time_format = opts.history.time_format,
    icons = opts.icons,
    open_key = self.state.open,
    unread = self.state.unread,
    mutes = self.state.mutes,
    lookup = function(id)
      return self.state.open and self.state:message(self.state.open, id)
    end,
  }
end

function Tab:chat_components()
  local C = ui.Component
  if #self.state.chats == 0 then
    local label = self.chats_loading and (Spinner.frame(self.chats) .. " loading chats…") or "no chats yet"
    return { C.row({ C.text.highlight(self.hl.Muted)(label) }) }
  end
  local ctx = self:render_ctx()
  local out = {}
  for _, chat in ipairs(self.state.chats) do
    out[#out + 1] = render.chat(chat, ctx)
  end
  return out
end

function Tab:history_components()
  local C = ui.Component
  local key = self.state.open
  if not key then
    return { C.row({ C.text.highlight(self.hl.Muted)("Pick a chat on the left (<CR>).") }) }
  end
  local history = self.state:history(key)
  if not history.loaded then
    return { C.row({ C.text.highlight(self.hl.Muted)("loading…") }) }
  end
  if #history.list == 0 and #self.state:pendings(key) == 0 then
    return { C.row({ C.text.highlight(self.hl.Muted)("No messages yet.") }) }
  end
  return render.history(history.list, self.state:pendings(key), self:render_ctx())
end

-- Winbars ------------------------------------------------------------------

local function escape(s)
  return (s:gsub("%%", "%%%%"))
end

function Tab:busy_glyph()
  self.spin = (self.spin or 0) + 1
  return Spinner.frames[(self.spin % #Spinner.frames) + 1]
end

function Tab:update_winbars()
  if not self:is_valid() then
    return
  end
  local hl = self.hl
  local spinning = false
  local conn = self.connection
  local status
  if conn.state == "connected" then
    status = ("%%#%s#● connected%%*"):format(hl.Connected)
  elseif conn.state == "connecting" then
    status = ("%%#%s#%s connecting%%*"):format(hl.Muted, self:busy_glyph())
    spinning = true
  else
    local retry = conn.retry_in_ms and (" · retry in %ds"):format(math.ceil(conn.retry_in_ms / 1000)) or ""
    status = ("%%#%s#○ disconnected%s%%*"):format(hl.Disconnected, escape(retry))
  end
  vim.wo[self.chats.win].winbar = " wuphf " .. status

  local key = self.state.open
  local parts = {}
  if key then
    local chat = self.state.by_key[key]
    parts[#parts + 1] = ("%%#%s#%s%%*"):format(hl.OpenChat, escape(chat and (chat.title or chat.chat_id) or key))
    if chat and chat.platform then
      parts[#parts + 1] = ("%%#%s#%s%%*"):format(hl.Muted, chat.platform)
    end
    local history = self.state:history(key)
    if history.loading then
      parts[#parts + 1] = ("%%#%s#%s loading older%%*"):format(hl.Muted, self:busy_glyph())
      spinning = true
    elseif history.oldest_reached then
      parts[#parts + 1] = ("%%#%s#start of chat%%*"):format(hl.Muted)
    end
  end
  parts[#parts + 1] = self.follow and ("%%#%s#follow: on%%*"):format(hl.Connected)
    or ("%%#%s#follow: off%%*"):format(hl.Disconnected)
  vim.wo[self.history.win].winbar = " " .. table.concat(parts, " · ")

  local compose = {}
  if key then
    local chat = self.state.by_key[key]
    compose[#compose + 1] = "→ " .. escape(chat and (chat.title or chat.chat_id) or key)
  end
  if self.reply then
    local target = self.state:message(self.reply.key, self.reply.id)
    local who = target and render.sender_of(target) or "message"
    local what = target and target.text and (target.text:gsub("%s+", " "):sub(1, 30)) or ""
    compose[#compose + 1] = ("%%#%s#↪ %s: %s%%*"):format(hl.Reply, escape(who), escape(what))
  end
  if #self.attachments > 0 then
    local names = vim.tbl_map(function(path)
      return vim.fn.fnamemodify(path, ":t")
    end, self.attachments)
    compose[#compose + 1] = ("%%#%s#📎 %s%%*"):format(hl.Attachment, escape(table.concat(names, ", ")))
  end
  local keys = config.get().keys.compose
  compose[#compose + 1] = ("%%#%s#%s send · %s attach%%*"):format(hl.Muted, escape(keys.send_insert), escape(keys.attach))
  vim.wo[self.compose.win].winbar = " " .. table.concat(compose, " · ")

  if spinning and not self.winbar_timer then
    self.winbar_timer = vim.fn.timer_start(80, function()
      self.winbar_timer = nil
      self:update_winbars()
    end)
  end
end

-- Chats --------------------------------------------------------------------

function Tab:render_chats()
  chats_view.render(self.chats)
end

function Tab:refresh_chats(callback)
  self.chats_loading = true
  Spinner.start(self.chats, "chats")
  self:call("list_chats", nil, function(call_err, chats)
    Spinner.stop(self.chats)
    self.chats_loading = false
    if call_err then
      err("could not list chats: " .. call_err)
    else
      self.state:set_chats(chats)
    end
    self:render_chats()
    self:update_winbars()
    if self.queued_query then
      local query = self.queued_query
      self.queued_query = nil
      self:open_query(query)
    end
    if callback then
      callback(call_err)
    end
  end)
end

function Tab:open_query(query)
  if self.chats_loading or #self.state.chats == 0 then
    self.queued_query = query
    return
  end
  local chat = self.state:find_chat(query)
  if not chat then
    return err(("no chat matches %q"):format(query))
  end
  self:open_chat(chat.key)
end

function Tab:open_chat(key)
  self.state:open_chat(key)
  self.reply = nil
  local chat = self.state.by_key[key]
  pcall(vim.api.nvim_buf_set_name, self.history.bufnr, "wuphf://chat/" .. key)
  self:render_chats()
  local history = self.state:history(key)
  self.history:render()
  self:update_winbars()
  if history.loaded then
    self.history:scroll_to_bottom()
  else
    self:load_newest(key)
  end
  vim.api.nvim_set_current_win(self.compose.win)
  local _ = chat
end

function Tab:load_newest(key, callback)
  local chat = self.state.by_key[key]
  if not chat then
    return
  end
  self:call("get_messages", {
    connector_id = chat.connector_id,
    chat_id = chat.chat_id,
    limit = config.get().page_size,
  }, function(call_err, messages)
    local history = self.state:history(key)
    if call_err then
      err("could not load messages: " .. call_err)
      return
    end
    local first_load = not history.loaded
    history.loaded = true
    if first_load and #messages < config.get().page_size then
      history.oldest_reached = true
    end
    local merge = self.state:merge(key, messages)
    if key == self.state.open then
      if first_load then
        self.history:render()
        self.history:scroll_to_bottom()
      else
        self:apply_merge(key, merge)
      end
      self:update_winbars()
    end
    if callback then
      callback()
    end
  end)
end

function Tab:load_older()
  local key = self.state.open
  if not key then
    return
  end
  local history = self.state:history(key)
  if not history.loaded or history.loading or history.oldest_reached then
    return
  end
  local chat = self.state.by_key[key]
  history.loading = true
  self:update_winbars()
  self:call("get_messages", {
    connector_id = chat.connector_id,
    chat_id = chat.chat_id,
    before_ms = self.state:oldest_ts(key),
    limit = config.get().page_size,
  }, function(call_err, messages)
    history.loading = false
    if call_err then
      err("could not load older messages: " .. call_err)
    else
      if #messages < config.get().page_size then
        history.oldest_reached = true
      end
      local merge = self.state:merge(key, messages)
      if key == self.state.open then
        self:apply_merge(key, merge)
      end
    end
    self:update_winbars()
  end)
end

-- History updates ------------------------------------------------------------

--- Show a merge's changes in the open chat's history with the smallest redraw.
function Tab:apply_merge(key, merge)
  if key ~= self.state.open or not self.history:is_valid() then
    return
  end
  local ctx = self:render_ctx()
  local history = self.state:history(key)
  if merge.inserted then
    return self:redraw()
  end
  for _, message in ipairs(merge.updated) do
    if not self.history:replace_component(history_view.message_tag(message.platform_message_id), { render.message(message, ctx) }) then
      return self:redraw()
    end
  end
  if #merge.prepended > 0 then
    local prepended = merge.prepended
    local next_message = history.list[#prepended + 1]
    -- The old first message's day separator goes when the page ends that day.
    if next_message and render.day_of(prepended[#prepended].timestamp_ms) == render.day_of(next_message.timestamp_ms) then
      local first = self.history:component_on_line(1, function(node)
        return node.options.tag and node.options.tag.kind == "day"
      end)
      if first then
        self.history:replace_component(function(node)
          return node == first
        end, {})
      end
    end
    if #history.list == #prepended then
      self.history:render()
    else
      self.history:prepend_components(render.messages_after(nil, prepended, ctx))
    end
  end
  if #merge.appended > 0 then
    local appended = merge.appended
    local previous = history.list[#history.list - #appended]
    if #self.state:pendings(key) > 0 or not previous then
      -- New messages go above the pending sends; redraw rather than splice.
      self.history:render()
      if self.follow then
        self.history:scroll_to_bottom()
      end
    else
      self.history:append_components(render.messages_after(previous, appended, ctx), self.follow)
    end
  end
end

function Tab:redraw()
  if not self.history:is_valid() then
    return
  end
  self.history:render()
  if self.follow then
    self.history:scroll_to_bottom()
  end
end

function Tab:toggle_follow()
  self.follow = not self.follow
  if self.follow then
    self.history:scroll_to_bottom()
  end
  self:update_winbars()
end

-- Sidecar pushes ---------------------------------------------------------------

function Tab:on_message(message)
  local key = statemod.key_of(message)
  local is_open = key == self.state.open
  local matched
  if is_open then
    matched = echo.find(self.state:pendings(key), message, now_ms())
  end
  local was_first_pending = matched and self.state:pendings(key)[1] == matched
  if matched then
    self.state:remove_pending(matched.ref)
    Spinner.stop_inline(self.history, matched.ref)
  end
  local result = self.state:on_live(message)
  self:render_chats()

  if is_open and result.merge then
    local merge = result.merge
    if matched and was_first_pending and #merge.appended == 1 and not merge.inserted and #merge.prepended == 0 then
      -- The echo takes its pending line's place.
      local ctx = self:render_ctx()
      local history = self.state:history(key)
      local previous = history.list[#history.list - 1]
      local replaced = self.history:replace_component(
        history_view.pending_tag(matched.ref),
        render.messages_after(previous, merge.appended, ctx)
      )
      if not replaced then
        self:redraw()
      elseif self.follow then
        self.history:scroll_to_bottom()
      end
    else
      if matched then
        self.history:replace_component(history_view.pending_tag(matched.ref), {})
      end
      self:apply_merge(key, merge)
    end
  end
  if not is_open or vim.api.nvim_get_current_tabpage() ~= self.tabpage then
    notify.message(message, self.state.by_key[key], self.state)
  end
end

function Tab:on_connection(connection)
  local reconnected = connection.state == "connected" and self.was_connected
  if connection.state == "connected" then
    self.was_connected = true
  end
  self.connection = connection
  self:update_winbars()
  if reconnected and self.session and self.session.ready then
    -- Fill what the outage missed.
    self:refresh_chats(function()
      if self.state.open and self.state:history(self.state.open).loaded then
        self:load_newest(self.state.open)
      end
    end)
  end
end

function Tab:on_progress(progress)
  local ref = progress.client_ref
  local percent = progress.total and progress.total > 0 and math.floor(progress.done * 100 / progress.total)
  local amount = percent and (percent .. "%") or render.human_size(progress.done)
  local pending = self.state:find_pending(ref)
  if pending then
    local label = #pending.files > 1 and ("uploading %d/%d · %s"):format((progress.file or 0) + 1, #pending.files, amount)
      or ("uploading " .. amount)
    Spinner.inline(self.history, ref, { find = history_view.pending_tag(ref), label = label, hl = self.hl.Pending })
  elseif media.downloading[ref] then
    media.on_progress(self, ref, amount)
  end
end

function Tab:on_exit(code, stderr)
  self.session = nil
  if self.closing then
    return
  end
  local tail = table.concat(vim.list_slice(stderr, math.max(1, #stderr - 5)), "\n")
  err(("the sidecar exited (%d)%s"):format(code, tail ~= "" and (":\n" .. tail) or ""))
  self.connection = { state = "disconnected", error = "sidecar exited" }
  self:update_winbars()
end

-- Sending ------------------------------------------------------------------

function Tab:focus_compose(insert)
  if not self.compose:is_valid() then
    return
  end
  vim.api.nvim_set_current_win(self.compose.win)
  if insert then
    vim.cmd("startinsert!")
  end
end

function Tab:set_reply(key, id)
  if key ~= self.state.open then
    return
  end
  self.reply = { key = key, id = id }
  self:update_winbars()
  self:focus_compose(true)
end

function Tab:clear_reply()
  if self.reply then
    self.reply = nil
    self:update_winbars()
  end
end

function Tab:send_compose()
  local key = self.state.open
  if not key then
    return err("open a chat first")
  end
  local text = compose_view.text(self.compose)
  if text == "" and #self.attachments == 0 then
    return
  end
  local pending = echo.pending(key, {
    text = text,
    files = self.attachments,
    reply_to = self.reply and self.reply.key == key and self.reply.id or nil,
  }, now_ms())
  compose_view.clear(self.compose)
  self.reply = nil
  self.attachments = {}
  self:update_winbars()
  self.state:add_pending(key, pending)
  local history = self.state:history(key)
  if #history.list == 0 and #self.state:pendings(key) == 1 then
    self.history:render()
  else
    self.history:append_components({ render.pending(pending, self:render_ctx()) }, true)
  end
  self:dispatch(pending)
end

--- Send a pending message through the sidecar.
function Tab:dispatch(pending)
  local chat = self.state.by_key[pending.key]
  Spinner.inline(self.history, pending.ref, {
    find = history_view.pending_tag(pending.ref),
    label = #pending.files > 0 and "uploading…" or "sending…",
    hl = self.hl.Pending,
  })
  self:call("send", {
    connector_id = chat.connector_id,
    chat_id = chat.chat_id,
    text = pending.text,
    reply_to = pending.reply_to,
    files = pending.files,
    client_ref = pending.ref,
  }, function(call_err, sent)
    local still = self.state:find_pending(pending.ref)
    if not still then
      return -- already echoed
    end
    if call_err then
      still.state = "failed"
      still.error = call_err
      Spinner.stop_inline(self.history, pending.ref)
      self.history:replace_component(history_view.pending_tag(pending.ref), { render.pending(still, self:render_ctx()) })
      return
    end
    still.platform_message_id = sent.platform_message_id
    Spinner.inline(self.history, pending.ref, {
      find = history_view.pending_tag(pending.ref),
      label = "sent, waiting for the echo",
      hl = self.hl.Pending,
    })
  end)
end

function Tab:retry(ref)
  local pending = self.state:find_pending(ref)
  if not pending or pending.state ~= "failed" then
    return
  end
  pending.state = "sending"
  pending.error = nil
  pending.created_ms = now_ms()
  self.history:replace_component(history_view.pending_tag(ref), { render.pending(pending, self:render_ctx()) })
  self:dispatch(pending)
end

function Tab:dismiss(ref)
  local pending = self.state:find_pending(ref)
  if not pending or pending.state ~= "failed" then
    return
  end
  self.state:remove_pending(ref)
  self.history:replace_component(history_view.pending_tag(ref), {})
end

-- Attachments, mutes ---------------------------------------------------------

function Tab:open_attachment(tag)
  media.open(self, tag)
end

function Tab:save_attachment(tag)
  media.save(self, tag)
end

function Tab:prompt_attach()
  media.prompt_attach(self)
end

function Tab:attach(path)
  local full = vim.fn.fnamemodify(vim.fn.expand(path), ":p")
  if vim.fn.filereadable(full) ~= 1 then
    return err(("cannot read %s"):format(path))
  end
  table.insert(self.attachments, full)
  self:update_winbars()
end

function Tab:remove_attachment()
  if #self.attachments > 0 then
    table.remove(self.attachments)
    self:update_winbars()
  end
end

function Tab:toggle_mute(key)
  key = key or self.state.open
  if not key then
    return
  end
  local muted = self.state:toggle_mute(key)
  store.update(function(data)
    data.mutes = self.state.mutes
  end)
  self:render_chats()
  local chat = self.state.by_key[key]
  vim.notify(("wuphf: %s %s"):format(chat and (chat.title or chat.chat_id) or key, muted and "muted" or "unmuted"))
end

function Tab:reconnect()
  self:call("reconnect", nil, function() end)
end

-- Closing ----------------------------------------------------------------------

function Tab:close()
  if self.closing then
    return
  end
  self.closing = true
  if M.instance == self then
    M.instance = nil
  end
  if self.winbar_timer then
    pcall(vim.fn.timer_stop, self.winbar_timer)
  end
  if self.session then
    self.session:stop()
    self.session = nil
  end
  vim.schedule(function()
    for _, view in ipairs({ self.compose, self.history, self.chats }) do
      if view and view:is_valid() then
        view:close()
      end
    end
  end)
end

M.Tab = Tab

return M
