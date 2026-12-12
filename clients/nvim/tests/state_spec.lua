local statemod = require("wuphf.state")

local function msg(id, ts, fields)
  return vim.tbl_extend("force", {
    connector_id = "wa",
    chat_id = "c1",
    platform = "whatsapp",
    platform_message_id = id,
    sender = "alice",
    text = "text " .. id,
    attachments = {},
    direction = "incoming",
    timestamp_ms = ts,
    deleted = false,
    edited = false,
  }, fields or {})
end

local function ids(list)
  return vim.tbl_map(function(m)
    return m.platform_message_id
  end, list)
end

return {
  ["chats keep the core's order and a live message moves its chat to the top"] = function()
    local s = statemod.new()
    s:set_chats({
      { connector_id = "wa", chat_id = "c1", title = "One", last_message_ts = 2 },
      { connector_id = "wa", chat_id = "c2", title = "Two", last_message_ts = 1 },
    })
    eq("wa/c1", s.chats[1].key)
    s:on_live(msg("x", 5, { chat_id = "c2", text = "hi\nthere" }))
    eq({ "wa/c2", "wa/c1" }, vim.tbl_map(function(c)
      return c.key
    end, s.chats))
    eq("hi there", s.chats[1].last_message_preview)
    local result = s:on_live(msg("y", 6, { chat_id = "c9" }))
    ok(result.created, "an unknown chat is created")
    eq("wa/c9", s.chats[1].key)
    eq(nil, s.chats[1].title)
  end,

  ["merge sorts appended, prepended, inserted and updated messages"] = function()
    local s = statemod.new()
    local first = s:merge("wa/c1", { msg("b", 20), msg("a", 10) })
    eq({ "a", "b" }, ids(first.appended))
    local later = s:merge("wa/c1", { msg("d", 40), msg("c", 30) })
    eq({ "c", "d" }, ids(later.appended))
    local older = s:merge("wa/c1", { msg("z", 1), msg("y", 2) })
    eq({ "z", "y" }, ids(older.prepended))
    eq({ "z", "y", "a", "b", "c", "d" }, ids(s:history("wa/c1").list))
    local middle = s:merge("wa/c1", { msg("m", 25) })
    ok(middle.inserted)
    eq({ "z", "y", "a", "b", "m", "c", "d" }, ids(s:history("wa/c1").list))
    local edit = s:merge("wa/c1", { msg("b", 20, { text = "changed", edited = true }) })
    eq({ "b" }, ids(edit.updated))
    eq("changed", s:message("wa/c1", "b").text)
    local same = s:merge("wa/c1", { msg("b", 20, { text = "changed", edited = true }) })
    eq(0, #same.updated, "an unchanged duplicate is no update")
  end,

  ["live messages merge only into a loaded history"] = function()
    local s = statemod.new()
    eq(nil, s:on_live(msg("a", 1)).merge)
    s:history("wa/c1").loaded = true
    eq({ "b" }, ids(s:on_live(msg("b", 2)).merge.appended))
  end,

  ["unread counts incoming messages outside the open chat"] = function()
    local s = statemod.new()
    s:on_live(msg("a", 1))
    s:on_live(msg("b", 2))
    s:on_live(msg("c", 3, { direction = "outgoing" }))
    s:on_live(msg("d", 4, { edited = true }))
    eq(2, s.unread["wa/c1"])
    s:open_chat("wa/c1")
    eq(nil, s.unread["wa/c1"])
    s:on_live(msg("e", 5))
    eq(nil, s.unread["wa/c1"], "the open chat gains no unread")
  end,

  ["pending sends are found and removed by ref"] = function()
    local s = statemod.new()
    s:add_pending("wa/c1", { ref = "p1" })
    s:add_pending("wa/c1", { ref = "p2" })
    eq("p2", s:find_pending("p2").ref)
    eq("p1", s:remove_pending("p1").ref)
    eq({ "p2" }, vim.tbl_map(function(p)
      return p.ref
    end, s:pendings("wa/c1")))
  end,

  ["find_chat prefers an exact title, then a substring"] = function()
    local s = statemod.new()
    s:set_chats({
      { connector_id = "wa", chat_id = "1", title = "Family group" },
      { connector_id = "tg", chat_id = "2", title = "Family" },
      { connector_id = "tg", chat_id = "work-chat" },
    })
    eq("tg/2", s:find_chat("family").key)
    eq("wa/1", s:find_chat("group").key)
    eq("tg/work-chat", s:find_chat("work").key)
    eq(nil, s:find_chat("nothing"))
  end,

  ["mutes toggle"] = function()
    local s = statemod.new()
    ok(s:toggle_mute("wa/c1"))
    ok(not s:toggle_mute("wa/c1"))
    eq(nil, s.mutes["wa/c1"])
  end,
}
