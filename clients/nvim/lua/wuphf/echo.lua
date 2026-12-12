-- Optimistic sends: a pending line stands for a message until the live stream
-- echoes it back. The echo is the outgoing message this client sent
-- (`sent_by`), matched by its native id once the send's answer gave one, else
-- by chat, text and attachment count within a time window (the answer can
-- arrive after the echo, or carry no id when the acknowledgement was late).

local M = {}

M.CLIENT = "wuphf-nvim"
M.WINDOW_MS = 30000

local counter = 0

--- A new pending send for chat `key`.
function M.pending(key, fields, now_ms)
  counter = counter + 1
  return {
    ref = ("pending-%d-%d"):format(now_ms, counter),
    key = key,
    text = fields.text or "",
    files = fields.files or {},
    reply_to = fields.reply_to,
    thread_id = fields.thread_id,
    created_ms = now_ms,
    state = "sending", -- "sending" | "failed"
  }
end

function M.matches(pending, message, now_ms)
  if message.direction ~= "outgoing" or message.sent_by ~= M.CLIENT then
    return false
  end
  if pending.key ~= (message.connector_id .. "/" .. message.chat_id) then
    return false
  end
  if pending.platform_message_id and pending.platform_message_id ~= "" then
    return pending.platform_message_id == message.platform_message_id
  end
  if now_ms - pending.created_ms > M.WINDOW_MS then
    return false
  end
  return (message.text or "") == pending.text and #(message.attachments or {}) == #pending.files
end

--- The first of `pendings` (oldest first) that `message` echoes, and its index.
function M.find(pendings, message, now_ms)
  for i, pending in ipairs(pendings) do
    if pending.state == "sending" and M.matches(pending, message, now_ms) then
      return pending, i
    end
  end
end

return M
