-- Against the real sidecar binary ($WUPHF_NVIM_BIN, else the repository's
-- debug build): the job starts, the handshake passes through `call` and
-- `nvim_exec_lua`, and the live loop reports the core (absent here) as down.
-- Skipped when no binary is built.

local rpc = require("wuphf.rpc")

local bin = vim.env.WUPHF_NVIM_BIN
if not bin or bin == "" then
  bin = rpc.repo_root .. "/target/debug/wuphf-nvim"
end
if vim.fn.executable(bin) ~= 1 then
  io.stdout:write("skip sidecar_spec: no wuphf-nvim at " .. bin .. "\n")
  return {}
end

-- A local port nothing listens on.
local function closed_port()
  local server = vim.uv.new_tcp()
  server:bind("127.0.0.1", 0)
  local port = server:getsockname().port
  server:close()
  return port
end

return {
  ["the real sidecar handshakes and reports the missing core"] = function()
    local connections = {}
    local exited
    local session, err = rpc.start({
      connection = function(c)
        connections[#connections + 1] = c
      end,
      exit = function(code)
        exited = code
      end,
    }, { cmd = bin, server = ("http://127.0.0.1:%d"):format(closed_port()), token = nil })
    ok(session, err)
    local hello_err, hello
    session:handshake(function(e, h)
      hello_err, hello = e or false, h
    end)
    ok(vim.wait(5000, function()
      return hello_err ~= nil
    end), "the handshake answers")
    eq(false, hello_err)
    eq(rpc.PROTOCOL, hello.protocol)
    ok(vim.wait(5000, function()
      for _, c in ipairs(connections) do
        if c.state == "disconnected" then
          return true
        end
      end
    end), "a disconnected push arrives")
    local down = vim.tbl_filter(function(c)
      return c.state == "disconnected"
    end, connections)[1]
    ok(down.error and down.retry_in_ms, vim.inspect(down))

    local call_err
    session:call("list_chats", nil, function(e)
      call_err = e or false
    end)
    ok(vim.wait(5000, function()
      return call_err ~= nil
    end))
    ok(call_err, "listing chats without a core fails with an error")

    session:stop()
    ok(vim.wait(5000, function()
      return exited ~= nil
    end), "the sidecar exits when stopped")
  end,
}
