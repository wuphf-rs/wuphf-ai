if vim.g.loaded_wuphf then
  return
end
vim.g.loaded_wuphf = true

vim.api.nvim_create_user_command("Wuphf", function(command)
  require("wuphf.commands").run(command.fargs)
end, {
  nargs = "*",
  desc = "wuphf: open the chat tab, or a subcommand (open, attach, mute, reconnect, redraw, build)",
  complete = function(lead, line, pos)
    return require("wuphf.commands").complete(lead, line, pos)
  end,
})
