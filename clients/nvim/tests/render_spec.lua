local render = require("wuphf.render")
local highlights = require("wuphf.highlights")
local Renderer = require("nvim-ui").Renderer

local hl = highlights.setup()

local function ctx(extra)
  return vim.tbl_extend("force", {
    hl = hl,
    time_format = "%H:%M",
    icons = require("wuphf.config").defaults.icons,
    open_key = nil,
    unread = {},
    mutes = {},
    lookup = function()
      return nil
    end,
  }, extra or {})
end

local function lines_of(components)
  local out = Renderer.new(components):render()
  return out.lines, out
end

-- 2026-12-12 10:05 local time.
local TS = os.time({ year = 2026, month = 12, day = 12, hour = 10, min = 5 }) * 1000

local function msg(fields)
  return vim.tbl_extend("force", {
    key = "wa/c1",
    connector_id = "wa",
    chat_id = "c1",
    platform_message_id = "m1",
    sender = "4915",
    sender_name = "Alice",
    text = "hello",
    attachments = {},
    direction = "incoming",
    timestamp_ms = TS,
    deleted = false,
    edited = false,
  }, fields or {})
end

return {
  ["a message is time, sender and text, further lines indented under the text"] = function()
    local lines = lines_of({ render.message(msg({ text = "one\ntwo" }), ctx()) })
    eq({ "10:05 Alice: one", "             two" }, lines)
    eq("10:05 Alice: ", vim.fn.matchstr(lines[1], render.HEADER_PATTERN))
  end,

  ["outgoing messages are yours"] = function()
    local lines = lines_of({ render.message(msg({ direction = "outgoing" }), ctx()) })
    eq("10:05 you: hello", lines[1])
  end,

  ["attachments get their own tagged line"] = function()
    local m = msg({
      text = "",
      attachments = { { media_id = "media-1", kind = "image", file_name = "cat.jpg", size_bytes = 2048 } },
    })
    local node = render.message(m, ctx())
    local lines, _ = lines_of({ node })
    eq("10:05 Alice: ", lines[1])
    eq("             📎 cat.jpg · image · 2.0 KB", lines[2])
    local attachment = node.children[2]
    eq("attachment", attachment.options.tag.kind)
    eq("media-1", attachment.options.tag.media_id)
  end,

  ["edits, deletes and replies are decorations"] = function()
    local target = msg({ platform_message_id = "m0", text = "the original", sender_name = "Bob" })
    local edited = render.message(msg({ edited = true, reply_to = "m0" }), ctx({
      lookup = function(id)
        return id == "m0" and target or nil
      end,
    }))
    local _, out = lines_of({ edited })
    local deco = out.decorations[1]
    eq({ { " (edited)", hl.Edited } }, deco.virt_text)
    eq("  ↪ Bob: the original", deco.virt_lines_above[1][1][1])

    local deleted = render.message(msg({ deleted = true, reply_to = "unknown" }), ctx())
    local _, out2 = lines_of({ deleted })
    eq(" (deleted)", out2.decorations[1].virt_text[1][1])
    eq("  ↪ (earlier message)", out2.decorations[1].virt_lines_above[1][1][1])
    local struck = vim.tbl_filter(function(h)
      return h.group == "WuphfDeleted"
    end, out2.highlights)
    eq(1, #struck)
  end,

  ["day separators appear where the day changes"] = function()
    local next_day = TS + 24 * 3600 * 1000
    local lines = lines_of(render.messages_after(nil, {
      msg({ platform_message_id = "a" }),
      msg({ platform_message_id = "b" }),
      msg({ platform_message_id = "c", timestamp_ms = next_day }),
    }, ctx()))
    eq(5, #lines)
    ok(lines[1]:find("Sat 12 Dec 2026", 1, true), lines[1])
    ok(lines[4]:find("Sun 13 Dec 2026", 1, true), lines[4])
    local continuing = lines_of(render.messages_after(msg(), { msg({ platform_message_id = "d" }) }, ctx()))
    eq(1, #continuing, "no separator for the same day")
  end,

  ["pending sends show dim, failures say how to retry"] = function()
    local p = { ref = "p1", text = "hi", files = { "/tmp/x/photo.png" }, created_ms = TS, state = "sending" }
    local lines, out = lines_of({ render.pending(p, ctx()) })
    eq({ "10:05 you: hi", "           📎 photo.png" }, lines)
    eq(0, #out.decorations)
    p.state, p.error = "failed", "connector offline"
    local _, failed = lines_of({ render.pending(p, ctx()) })
    ok(failed.decorations[1].virt_text[1][1]:find("connector offline (R retry, x dismiss)", 1, true))
  end,

  ["a chat line marks open, unread and muted chats"] = function()
    local chat = { key = "wa/c1", platform = "whatsapp", chat_id = "c1", title = "Alice", last_message_preview = "hey" }
    eq({ "  W Alice  hey" }, lines_of({ render.chat(chat, ctx()) }))
    eq({ "▶ W Alice (3)  hey" }, lines_of({ render.chat(chat, ctx({ open_key = "wa/c1", unread = { ["wa/c1"] = 3 } })) }))
    eq({ "  W Alice ∅  hey" }, lines_of({ render.chat(chat, ctx({ mutes = { ["wa/c1"] = true } })) }))
    local untitled = { key = "tg/9", platform = "nope", chat_id = "9" }
    eq({ "  ? 9" }, lines_of({ render.chat(untitled, ctx()) }))
  end,

  ["sizes read like people write them"] = function()
    eq("512 B", render.human_size(512))
    eq("1.5 KB", render.human_size(1536))
    eq("3.0 MB", render.human_size(3 * 1024 * 1024))
    eq(nil, render.human_size(nil))
  end,
}
