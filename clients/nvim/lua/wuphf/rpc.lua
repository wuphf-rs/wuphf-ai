-- The sidecar: started as an RPC job, spoken to with `call` notifications
-- (never `rpcrequest`, which would block the editor), answered and fed through
-- `_receive`, which the sidecar invokes with `nvim_exec_lua`.

local config = require("wuphf.config")

local M = {}

--- The sidecar protocol this plugin speaks (crates/wuphf-nvim PROTOCOL).
M.PROTOCOL = 1

-- The plugin's directory (clients/nvim) and the repository root above it.
local plugin_root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":h:h:h")
M.repo_root = vim.fn.fnamemodify(plugin_root, ":h:h")

--- The running session, if any. Only one exists at a time.
M.session = nil

local Session = {}
Session.__index = Session

--- The sidecar command: `opts.cmd`, else `wuphf-nvim` on PATH, else the
--- repository's release build. Returns a list, or nil and why.
function M.command(opts)
  opts = opts or config.get()
  local base
  if opts.cmd then
    base = type(opts.cmd) == "table" and vim.deepcopy(opts.cmd) or { opts.cmd }
  elseif vim.fn.executable("wuphf-nvim") == 1 then
    base = { "wuphf-nvim" }
  else
    local built = M.repo_root .. "/target/release/wuphf-nvim"
    if vim.fn.executable(built) == 1 then
      base = { built }
    else
      return nil, "wuphf-nvim not found on PATH; install it with the core, or run :Wuphf build"
    end
  end
  vim.list_extend(base, { "--server", opts.server })
  return base
end

--- Start the sidecar. `handlers` gets `message`, `connection`, `progress` and
--- `exit(code, stderr_lines)`. Returns a session, or nil and why.
function M.start(handlers, opts)
  opts = opts or config.get()
  local cmd, err = M.command(opts)
  if not cmd then
    return nil, err
  end
  local token, token_err = config.resolve_token(opts.token)
  if token_err then
    return nil, token_err
  end
  local self = setmetatable({
    handlers = handlers,
    pending = {},
    next_id = 0,
    stderr = {},
    ready = false,
  }, Session)
  local env = { WUPHF_OBSERVER_TOKEN = token or "" }
  local ok, chan = pcall(vim.fn.jobstart, cmd, {
    rpc = true,
    env = env,
    on_stderr = function(_, data)
      for _, line in ipairs(data or {}) do
        if line ~= "" then
          table.insert(self.stderr, line)
          if #self.stderr > 50 then
            table.remove(self.stderr, 1)
          end
        end
      end
    end,
    on_exit = function(_, code)
      self.chan = nil
      self:fail_pending("the sidecar exited")
      if M.session == self then
        M.session = nil
      end
      if self.handlers.exit then
        self.handlers.exit(code, self.stderr)
      end
    end,
  })
  if not ok or chan <= 0 then
    return nil, ("could not start %s: %s"):format(cmd[1], ok and chan or tostring(chan))
  end
  self.chan = chan
  M.session = self
  return self
end

--- Call `method` with `params`; `callback(err, result)` runs on the main loop.
function Session:call(method, params, callback)
  if not self.chan then
    vim.schedule(function()
      callback("the sidecar is not running")
    end)
    return
  end
  self.next_id = self.next_id + 1
  local id = self.next_id
  self.pending[id] = callback
  local ok, err = pcall(vim.rpcnotify, self.chan, "call", id, method, params or vim.empty_dict())
  if not ok then
    self.pending[id] = nil
    vim.schedule(function()
      callback(tostring(err))
    end)
  end
end

--- Check the sidecar speaks our protocol; `callback(err, hello)`.
function Session:handshake(callback)
  self:call("hello", nil, function(err, hello)
    if err then
      return callback(err)
    end
    if type(hello) ~= "table" or hello.protocol ~= M.PROTOCOL then
      return callback(
        ("wuphf-nvim %s speaks protocol %s, this plugin needs %d: update %s"):format(
          hello and hello.version or "?",
          hello and tostring(hello.protocol) or "?",
          M.PROTOCOL,
          (hello and hello.protocol or 0) < M.PROTOCOL and "wuphf-nvim" or "the plugin"
        )
      )
    end
    self.ready = true
    callback(nil, hello)
  end)
end

function Session:fail_pending(reason)
  local pending = self.pending
  self.pending = {}
  for _, callback in pairs(pending) do
    callback(reason)
  end
end

function Session:stop()
  if self.chan then
    pcall(vim.fn.jobstop, self.chan)
  end
  self.chan = nil
  if M.session == self then
    M.session = nil
  end
end

function Session:receive(kind, payload)
  if kind == "response" then
    local callback = self.pending[payload.id]
    self.pending[payload.id] = nil
    if callback then
      callback(payload.error, payload.result)
    end
  elseif self.handlers[kind] then
    self.handlers[kind](payload)
  end
end

--- Entry point the sidecar calls (`nvim_exec_lua`). Errors are caught here:
--- one bad handler must not break the channel.
function M._receive(kind, payload)
  local session = M.session
  if not session then
    return
  end
  local ok, err = pcall(session.receive, session, kind, payload)
  if not ok then
    vim.schedule(function()
      vim.notify(("wuphf: %s handler failed: %s"):format(kind, err), vim.log.levels.ERROR)
    end)
  end
end

--- Build the sidecar from this repository (`cargo build --release`).
--- `callback(ok)` runs when done.
function M.build(callback)
  vim.notify("wuphf: building wuphf-nvim…", vim.log.levels.INFO)
  vim.system(
    { "cargo", "build", "--release", "--locked", "-p", "wuphf-nvim" },
    { cwd = M.repo_root, text = true },
    vim.schedule_wrap(function(result)
      if result.code == 0 then
        vim.notify("wuphf: built " .. M.repo_root .. "/target/release/wuphf-nvim", vim.log.levels.INFO)
      else
        local tail = vim.split(vim.trim(result.stderr or ""), "\n")
        vim.notify(
          "wuphf: build failed:\n" .. table.concat(vim.list_slice(tail, math.max(1, #tail - 15)), "\n"),
          vim.log.levels.ERROR
        )
      end
      if callback then
        callback(result.code == 0)
      end
    end)
  )
end

M.Session = Session

return M
