local echo = require("wuphf.echo")

local function outgoing(fields)
  return vim.tbl_extend("force", {
    connector_id = "wa",
    chat_id = "c1",
    platform_message_id = "native-1",
    direction = "outgoing",
    sent_by = "wuphf-nvim",
    text = "hello",
    attachments = {},
  }, fields or {})
end

return {
  ["an echo matches by chat and text inside the window"] = function()
    local p = echo.pending("wa/c1", { text = "hello" }, 1000)
    ok(echo.matches(p, outgoing(), 2000))
    ok(not echo.matches(p, outgoing({ text = "other" }), 2000))
    ok(not echo.matches(p, outgoing({ chat_id = "c2" }), 2000))
    ok(not echo.matches(p, outgoing(), 1000 + echo.WINDOW_MS + 1), "too late")
  end,

  ["only this client's outgoing messages are echoes"] = function()
    local p = echo.pending("wa/c1", { text = "hello" }, 1000)
    ok(not echo.matches(p, outgoing({ sent_by = "wuphf-tui" }), 1000))
    ok(not echo.matches(p, outgoing({ direction = "incoming" }), 1000))
  end,

  ["a known native id decides alone"] = function()
    local p = echo.pending("wa/c1", { text = "hello" }, 1000)
    p.platform_message_id = "native-7"
    ok(not echo.matches(p, outgoing(), 1000))
    ok(echo.matches(p, outgoing({ platform_message_id = "native-7", text = "edited later" }), 99999999))
    p.platform_message_id = ""
    ok(echo.matches(p, outgoing(), 1000), "an empty id (late ack) falls back to text")
  end,

  ["attachments must match in number"] = function()
    local p = echo.pending("wa/c1", { text = "", files = { "/a.png" } }, 1000)
    ok(not echo.matches(p, outgoing({ text = "" }), 1000))
    ok(echo.matches(p, outgoing({ text = "", attachments = { { media_id = "m" } } }), 1000))
  end,

  ["find takes the oldest sending pending and skips failed ones"] = function()
    local a = echo.pending("wa/c1", { text = "hello" }, 1000)
    local b = echo.pending("wa/c1", { text = "hello" }, 1001)
    a.state = "failed"
    local found, index = echo.find({ a, b }, outgoing(), 1500)
    eq(b.ref, found.ref)
    eq(2, index)
    ok(a.ref ~= b.ref, "refs are unique")
  end,
}
