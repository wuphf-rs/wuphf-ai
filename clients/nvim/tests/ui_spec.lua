-- The tab end to end against a fake sidecar session: calls are answered from
-- tables, pushes are injected. After each incremental update the history must
-- read exactly as a full redraw would draw it.

local rpc = require("wuphf.rpc")
local store = require("wuphf.store")
local tabmod = require("wuphf.ui.tab")

store.path = function()
  return TEST_SCRATCH .. "/wuphf.json"
end

local DAY = 24 * 3600 * 1000
local BASE = os.time({ year = 2026, month = 12, day = 10, hour = 9, min = 0 }) * 1000

local function msg(id, ts, fields)
  return vim.tbl_extend("force", {
    connector_id = "wa",
    chat_id = "c1",
    platform = "whatsapp",
    platform_message_id = id,
    sender = "alice",
    sender_name = "Alice",
    text = "text " .. id,
    attachments = {},
    direction = "incoming",
    timestamp_ms = ts,
    deleted = false,
    edited = false,
  }, fields or {})
end

local fake
local server_messages

local function install_fake(extra)
  server_messages = {}
  fake = { calls = {}, stopped = false }
  local responses = vim.tbl_extend("force", {
    list_chats = function()
      return nil,
        {
          { connector_id = "wa", chat_id = "c1", platform = "whatsapp", title = "Alice", last_message_ts = 3, last_message_preview = "" },
          { connector_id = "tg", chat_id = "c2", platform = "telegram", title = "Group", last_message_ts = 2, last_message_preview = "" },
        }
    end,
    get_messages = function(params)
      local out = {}
      for _, m in ipairs(server_messages) do
        if m.chat_id == params.chat_id and (not params.before_ms or m.timestamp_ms < params.before_ms) then
          out[#out + 1] = m
        end
      end
      table.sort(out, function(a, b)
        return a.timestamp_ms > b.timestamp_ms
      end)
      return nil, vim.list_slice(out, 1, params.limit)
    end,
    send = function()
      return nil, { platform_message_id = "native-1", media_ids = {} }
    end,
  }, extra or {})
  function fake:call(method, params, cb)
    table.insert(self.calls, { method = method, params = params })
    local respond = responses[method]
    if respond then
      vim.schedule(function()
        cb(respond(params))
      end)
    end
  end
  function fake:handshake(cb)
    self.ready = true
    cb(nil, { protocol = 1, version = "test" })
  end
  function fake:stop()
    self.stopped = true
  end
  rpc.start = function(handlers)
    fake.handlers = handlers
    return fake
  end
end

local function settle()
  vim.wait(30, function()
    return false
  end)
end

local function lines(view)
  return vim.api.nvim_buf_get_lines(view.bufnr, 0, -1, false)
end

--- The history now, and after a full redraw: they must be equal.
local function assert_matches_full_render(tab, message)
  local incremental = lines(tab.history)
  tab.history:render()
  eq(lines(tab.history), incremental, message or "incremental render equals a full render")
end

local function open(extra)
  require("wuphf.config").setup({ page_size = 3, notify = { enabled = true } })
  os.remove(store.path())
  install_fake(extra)
  local tab = tabmod.open()
  settle()
  return tab
end

local function close(tab)
  tab:close()
  settle()
end

local function last_line(view)
  local all = lines(view)
  return all[#all]
end

return {
  ["the tab lays out list, history and compose and lists the chats"] = function()
    local tab = open()
    eq(3, #vim.api.nvim_tabpage_list_wins(tab.tabpage))
    eq(34, vim.api.nvim_win_get_width(tab.chats.win))
    local history_pos = vim.api.nvim_win_get_position(tab.history.win)
    local compose_pos = vim.api.nvim_win_get_position(tab.compose.win)
    ok(compose_pos[1] > history_pos[1] and compose_pos[2] == history_pos[2], "compose sits under the history")
    eq({ "  W Alice", "  T Group" }, lines(tab.chats))
    ok(vim.wo[tab.history.win].wrap and vim.wo[tab.history.win].breakindentopt == "list:-1")
    close(tab)
    ok(fake.stopped, "closing stops the sidecar")
    eq(nil, tabmod.instance)
  end,

  ["opening a chat loads its newest page; live messages append"] = function()
    local tab = open()
    for i = 1, 5 do
      server_messages[#server_messages + 1] = msg("m" .. i, BASE + i * 60000)
    end
    tab:open_chat("wa/c1")
    settle()
    local shown = lines(tab.history)
    eq("09:05 Alice: text m5", shown[#shown])
    eq(4, #shown, "a day separator and the newest 3")
    ok(lines(tab.chats)[1]:find("▶", 1, true), "the open chat is marked")

    fake.handlers.message(msg("m6", BASE + 6 * 60000, { text = "live" }))
    eq("09:06 Alice: live", last_line(tab.history))
    assert_matches_full_render(tab)

    fake.handlers.message(msg("m7", BASE + DAY, { text = "tomorrow" }))
    local after = lines(tab.history)
    ok(after[#after - 1]:find("Fri 11 Dec 2026", 1, true), "a new day gets its separator")
    assert_matches_full_render(tab)
    close(tab)
  end,

  ["older pages prepend and keep one separator per day"] = function()
    local tab = open()
    for i = 1, 7 do
      server_messages[#server_messages + 1] = msg("m" .. i, BASE + i * 60000)
    end
    tab:open_chat("wa/c1")
    settle()
    tab:load_older()
    settle()
    local shown = lines(tab.history)
    eq(7, #shown, "one separator and six messages")
    eq(1, #vim.tbl_filter(function(l)
      return l:find("──", 1, true) ~= nil
    end, shown))
    assert_matches_full_render(tab)
    tab:load_older()
    settle()
    ok(tab.state:history("wa/c1").oldest_reached, "a short page ends the history")
    assert_matches_full_render(tab)
    close(tab)
  end,

  ["a send shows pending, then the echo takes its place"] = function()
    local tab = open()
    server_messages[1] = msg("m1", BASE)
    tab:open_chat("wa/c1")
    settle()
    vim.api.nvim_buf_set_lines(tab.compose.bufnr, 0, -1, false, { "hi there", "" })
    tab:send_compose()
    eq({ "" }, lines(tab.compose), "compose is cleared")
    local pending_line = last_line(tab.history)
    ok(pending_line:find("you: hi there", 1, true), pending_line)
    settle()
    local call = fake.calls[#fake.calls]
    eq("send", call.method)
    eq("hi there", call.params.text)
    ok(call.params.client_ref, "the send names its pending line")

    fake.handlers.message(msg("native-1", BASE + 60000, {
      direction = "outgoing",
      sent_by = "wuphf-nvim",
      text = "hi there",
    }))
    eq(0, #tab.state:pendings("wa/c1"))
    eq("09:01 you: hi there", last_line(tab.history))
    assert_matches_full_render(tab)
    close(tab)
  end,

  ["a failed send can be dismissed"] = function()
    local tab = open({
      send = function()
        return "connector offline"
      end,
    })
    tab:open_chat("wa/c1")
    settle()
    vim.api.nvim_buf_set_lines(tab.compose.bufnr, 0, -1, false, { "doomed" })
    tab:send_compose()
    settle()
    local pending = tab.state:pendings("wa/c1")[1]
    eq("failed", pending.state)
    eq("connector offline", pending.error)
    assert_matches_full_render(tab)
    tab:dismiss(pending.ref)
    eq(0, #tab.state:pendings("wa/c1"))
    eq({ "No messages yet." }, (function()
      tab.history:render()
      return lines(tab.history)
    end)())
    close(tab)
  end,

  ["edits and deletes re-render the message in place"] = function()
    local tab = open()
    server_messages = { msg("m1", BASE), msg("m2", BASE + 60000) }
    tab:open_chat("wa/c1")
    settle()
    fake.handlers.message(msg("m1", BASE, { text = "fixed", edited = true }))
    ok(lines(tab.history)[2]:find("fixed", 1, true))
    fake.handlers.message(msg("m2", BASE + 60000, { deleted = true }))
    assert_matches_full_render(tab)
    close(tab)
  end,

  ["other chats notify unless muted, and count as unread"] = function()
    local tab = open()
    tab:open_chat("wa/c1")
    settle()
    local notes = {}
    local original = vim.notify
    vim.notify = function(text)
      notes[#notes + 1] = text
    end
    fake.handlers.message(msg("g1", BASE, { connector_id = "tg", chat_id = "c2", sender_name = "Bob", text = "ping" }))
    tab:toggle_mute("tg/c2")
    fake.handlers.message(msg("g2", BASE + 1, { connector_id = "tg", chat_id = "c2", text = "quiet" }))
    vim.notify = original
    eq("Group — Bob: ping", notes[1])
    eq(2, #notes, "the mute toggle announced itself; the muted chat did not notify")
    ok(notes[2]:find("muted", 1, true))
    eq(2, tab.state.unread["tg/c2"])
    ok(lines(tab.chats)[1]:find("Group (2) ∅", 1, true), lines(tab.chats)[1])
    eq(true, store.load().mutes["tg/c2"], "mutes persist")
    close(tab)
  end,

  ["a reconnect refetches the chats and the open chat"] = function()
    local tab = open()
    server_messages = { msg("m1", BASE) }
    tab:open_chat("wa/c1")
    settle()
    fake.handlers.connection({ state = "connected" })
    fake.handlers.connection({ state = "disconnected", error = "gone", retry_in_ms = 500 })
    server_messages[2] = msg("m2", BASE + 60000, { text = "missed" })
    local before = #fake.calls
    fake.handlers.connection({ state = "connected" })
    settle()
    local methods = vim.tbl_map(function(c)
      return c.method
    end, vim.list_slice(fake.calls, before + 1))
    eq({ "list_chats", "get_messages" }, methods)
    eq("09:01 Alice: missed", last_line(tab.history))
    assert_matches_full_render(tab)
    close(tab)
  end,
}
