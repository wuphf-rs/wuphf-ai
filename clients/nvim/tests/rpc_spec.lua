local config = require("wuphf.config")
local rpc = require("wuphf.rpc")

local function session()
  return setmetatable({ handlers = {}, pending = {}, next_id = 0, stderr = {} }, rpc.Session)
end

return {
  ["responses resolve their call; pushes reach their handler"] = function()
    local s = session()
    local got
    s.pending[4] = function(err, result)
      got = { err = err, result = result }
    end
    local pushed
    s.handlers.message = function(payload)
      pushed = payload
    end
    rpc.session = s
    rpc._receive("response", { id = 4, result = { 1, 2 } })
    rpc._receive("message", { text = "hi" })
    rpc._receive("response", { id = 99 })
    rpc.session = nil
    eq({ result = { 1, 2 } }, got)
    eq({ text = "hi" }, pushed)
    eq(nil, s.pending[4])
  end,

  ["receiving without a session does nothing"] = function()
    rpc.session = nil
    rpc._receive("message", {})
  end,

  ["a handshake refuses another protocol"] = function()
    local s = session()
    s.call = function(_, method, _, cb)
      eq("hello", method)
      cb(nil, { protocol = 2, version = "9.9.9" })
    end
    local err
    s:handshake(function(e)
      err = e
    end)
    ok(err and err:find("protocol 2", 1, true) and err:find("update the plugin", 1, true), err)
    s.call = function(_, _, _, cb)
      cb(nil, { protocol = rpc.PROTOCOL, version = "0.5.1" })
    end
    s:handshake(function(e)
      err = e
    end)
    eq(nil, err)
    ok(s.ready)
  end,

  ["the command comes from opts.cmd, with the server"] = function()
    eq({ "/x/wuphf-nvim", "--server", "http://h:1" }, rpc.command({ cmd = "/x/wuphf-nvim", server = "http://h:1" }))
    eq({ "ssh", "host", "wuphf-nvim", "--server", "http://h:1" }, rpc.command({
      cmd = { "ssh", "host", "wuphf-nvim" },
      server = "http://h:1",
    }))
  end,

  ["tokens come from the environment or a command"] = function()
    vim.env.WUPHF_TEST_TOKEN = "from-env"
    eq("from-env", (config.resolve_token({ env = "WUPHF_TEST_TOKEN" })))
    vim.env.WUPHF_TEST_TOKEN = nil
    local none, err = config.resolve_token({ env = "WUPHF_TEST_TOKEN" })
    eq(nil, none)
    ok(err:find("WUPHF_TEST_TOKEN", 1, true))
    eq("from-cmd", (config.resolve_token({ cmd = { "printf", "from-cmd\nsecond line" } })))
    local _, failed = config.resolve_token({ cmd = { "false" } })
    ok(failed:find("exited 1", 1, true), failed)
    eq(nil, (config.resolve_token(nil)))
    local _, bad = config.resolve_token("literal")
    ok(bad ~= nil)
  end,

  ["setup merges over the defaults"] = function()
    local merged = config.setup({ layout = { chats_width = 50 }, notify = { desktop = true } })
    eq(50, merged.layout.chats_width)
    eq(4, merged.layout.compose_height)
    eq(true, merged.notify.desktop)
    eq("<CR>", merged.keys.compose.send_normal)
    config.setup({})
  end,
}
