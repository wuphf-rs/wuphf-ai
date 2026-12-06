package telegramconnector

import (
	"context"
	"fmt"
	"math/rand"
	"strings"
	"time"

	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/version"
)

// botCommand is one command of the bridge on Telegram: listed by /help and
// /start, and offered in a bot's command menu (what Telegram shows on "/").
// The commands themselves are served elsewhere: the panel command by the
// panel, /help and /start here, /pack by the normalizer, and the topic
// commands (/status, /post, /resync) by the core, which reads them from the
// owner's messages in a mirror topic.
type botCommand struct {
	name string
	// usage is how /help shows it, after the slash and name.
	usage string
	// description is the menu's one line (at most 256 characters).
	description string
	// private: offered in private chats; groups: offered to group admins.
	private, groups bool
	// menu: offered in the command menu at all. A command Telegram would
	// send as /cmd@bot from the menu, which its handler does not read that
	// way, stays out of it.
	menu bool
}

// The commands /help and /start answer, besides the panel command.
const (
	helpCommand  = "help"
	startCommand = "start"
)

// The commands the panel serves under its own (plan 102): /update is
// `/<panel> update`, /restart telegram is `/<panel> restart telegram`. The
// core decides what they do; the connector only forwards them, in private
// chats with a bot, since they act on the whole bridge.
const (
	updateCommand  = "update"
	restartCommand = "restart"
)

// aliasArgs is the panel arguments a /update or /restart (with or without
// `!`, and the text after it) stands for; false for any other text.
func aliasArgs(text string, names map[string]bool) (string, bool) {
	for _, alias := range []string{updateCommand, restartCommand} {
		for _, word := range []string{alias, alias + "!"} {
			if rest, ok := matchCommand(text, word, names); ok {
				return strings.TrimSpace(word + " " + rest), true
			}
		}
	}
	return "", false
}

// botCommands lists the bridge's commands, the panel command (without the
// slash) first.
func botCommands(panel string) []botCommand {
	return []botCommand{
		{name: panel, usage: "", description: "Open the wuphf settings", private: true, groups: true, menu: true},
		{name: panel, usage: " help", description: "the settings as text commands (list, get, set…)"},
		{name: helpCommand, description: "List the wuphf commands", private: true, groups: true, menu: true},
		{name: startCommand, description: "Check that wuphf is up", private: true, groups: true, menu: true},
		{name: updateCommand, description: "Install the newest wuphf release and restart everything (/update! skips the preview)", private: true, menu: true},
		{name: restartCommand, usage: " [part]", description: "Restart every wuphf part, or the ones matching (/restart telegram)", private: true, menu: true},
		{name: "status", usage: " <text>", description: "Post to the topic's WhatsApp Status (/status! skips the preview)", groups: true, menu: true},
		{name: "post", usage: " <text>", description: "Post to the topic's channel (/post! skips the preview)", groups: true, menu: true},
		{name: "resync", usage: " [all]", description: "Rename the topic after its chat (all: every topic)", groups: true, menu: true},
		{name: packCommand, description: "Reply to a sticker to send its whole pack", groups: true},
	}
}

// commandMenus are the command menus a bot registers: its private chats, and
// the admins of the groups it is in (owners run their bridge groups; other
// members get no answer anyway).
func commandMenus(panel string) []*tg.BotsSetBotCommandsRequest {
	var private, groups []tg.BotCommand
	for _, command := range botCommands(panel) {
		if !command.menu {
			continue
		}
		entry := tg.BotCommand{Command: command.name, Description: command.description}
		if command.private {
			private = append(private, entry)
		}
		if command.groups {
			groups = append(groups, entry)
		}
	}
	return []*tg.BotsSetBotCommandsRequest{
		{Scope: &tg.BotCommandScopeUsers{}, Commands: private},
		{Scope: &tg.BotCommandScopeChatAdmins{}, Commands: groups},
	}
}

// setCommandMenus registers the command menus, returning the first failure
// (the commands still work without a menu).
func setCommandMenus(ctx context.Context, api *tg.Client, panel string) error {
	for _, menu := range commandMenus(panel) {
		if _, err := api.BotsSetBotCommands(ctx, menu); err != nil {
			return fmt.Errorf("set the %T command menu: %w", menu.Scope, err)
		}
	}
	return nil
}

// helpText is the answer to /help: every command, the ones typed in a mirror
// topic apart.
func helpText(panel string) string {
	var text strings.Builder
	text.WriteString("wuphf commands (owners only):\n")
	write := func(command botCommand) {
		fmt.Fprintf(&text, "/%s%s — %s\n", command.name, command.usage, command.description)
	}
	commands := botCommands(panel)
	for _, command := range commands {
		if command.private {
			write(command)
		}
	}
	for _, command := range commands {
		if !command.private && command.name == panel {
			write(command)
		}
	}
	text.WriteString("\nIn a mirror topic:\n")
	for _, command := range commands {
		if !command.private && command.name != panel {
			write(command)
		}
	}
	return strings.TrimRight(text.String(), "\n")
}

// processStart is when this connector started, for /start's uptime.
var processStart = time.Now()

// startText is the answer to /start: that the bridge is up, its version and
// how long it has been, then the help.
func startText(panel string, uptime time.Duration) string {
	return fmt.Sprintf("👋 wuphf is up.\nwuphf-telegram %s, up %s\n\n%s",
		version.Version, formatUptime(uptime), helpText(panel))
}

// formatUptime reads like "2d 3h 4m", down to seconds under a minute.
func formatUptime(uptime time.Duration) string {
	if uptime < time.Minute {
		return fmt.Sprintf("%ds", int(uptime.Seconds()))
	}
	minutes := int(uptime / time.Minute)
	days, hours, minutes := minutes/(24*60), minutes/60%24, minutes%60
	var parts []string
	if days > 0 {
		parts = append(parts, fmt.Sprintf("%dd", days))
	}
	if days > 0 || hours > 0 {
		parts = append(parts, fmt.Sprintf("%dh", hours))
	}
	parts = append(parts, fmt.Sprintf("%dm", minutes))
	return strings.Join(parts, " ")
}

// infoText is the answer to /help or /start in text, the command's arguments
// ignored, or false when text is neither.
func infoText(text, panel string, names map[string]bool) (string, bool) {
	if _, ok := matchCommand(text, helpCommand, names); ok {
		return helpText(panel), true
	}
	if _, ok := matchCommand(text, startCommand, names); ok {
		return startText(panel, time.Since(processStart)), true
	}
	return "", false
}

// sendInfo answers message in peer with text, in the message's forum topic
// when it is in one.
func sendInfo(ctx context.Context, api *tg.Client, peer tg.InputPeerClass, message *tg.Message, text string) error {
	reply := &tg.InputReplyToMessage{ReplyToMsgID: message.ID}
	if topic, ok := topicRootID(message); ok {
		reply.SetTopMsgID(topic)
	}
	_, err := api.MessagesSendMessage(ctx, &tg.MessagesSendMessageRequest{
		Peer:     peer,
		Message:  text,
		RandomID: rand.Int63(),
		ReplyTo:  reply,
	})
	return err
}
