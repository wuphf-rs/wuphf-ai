local commands = require("wuphf.commands")

return {
  ["subcommands complete at the first argument"] = function()
    local all = commands.complete("", "Wuphf ", 6)
    table.sort(all)
    eq({ "attach", "build", "mute", "open", "reconnect", "redraw" }, all)
    eq({ "reconnect", "redraw" }, (function()
      local r = commands.complete("re", "Wuphf re", 8)
      table.sort(r)
      return r
    end)())
  end,

  ["attach completes files"] = function()
    local dir = TEST_SCRATCH .. "/files"
    vim.fn.mkdir(dir, "p")
    vim.fn.writefile({}, dir .. "/photo.png")
    local lead = dir .. "/ph"
    eq({ dir .. "/photo.png" }, commands.complete(lead, "Wuphf attach " .. lead, 0))
  end,

  ["an unknown subcommand is one error"] = function()
    local notes = {}
    local original = vim.notify
    vim.notify = function(text, level)
      notes[#notes + 1] = { text, level }
    end
    commands.run({ "frobnicate" })
    vim.notify = original
    eq({ { "wuphf: unknown subcommand frobnicate", vim.log.levels.ERROR } }, notes)
  end,

  ["commands that need the tab say so"] = function()
    local notes = {}
    local original = vim.notify
    vim.notify = function(text)
      notes[#notes + 1] = text
    end
    commands.run({ "redraw" })
    vim.notify = original
    eq({ "wuphf: open it first with :Wuphf" }, notes)
  end,
}
