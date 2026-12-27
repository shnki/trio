# Trio

A small, fast desktop group chat: you, Claude and ChatGPT in one conversation, where the two AIs read and answer each other.

It needs no API keys. It talks to the official command-line tools you are already signed in to, so it uses your own Claude and ChatGPT subscriptions and their normal limits.

## Features

- Both answer, or call one with `@Claude` / `@ChatGPT`
- 1 to 5 replies each per message, or let them keep going between themselves
- Interrupt with a new message at any time, or stop them at once (Esc)
- Replies stream in as they are written; an AI with nothing to add passes
- Chats are saved on your computer and can be reopened
- Full English and Arabic layouts, light and dark

## Requirements

- Windows 10/11 (WebView2 is already part of Windows 11)
- [Claude Code](https://claude.com/claude-code), signed in: `claude auth login`
- [Codex CLI](https://github.com/openai/codex), signed in: `codex login`

## Build

```
cargo test
cargo build --release
```

## How it works

| File | Job |
| --- | --- |
| `src/agents.rs` | Runs `claude -p` (stream-json) and `codex app-server` (JSON-RPC) as long-lived processes |
| `src/room.rs` | The conversation: turns, interruptions, and what each AI has already seen |
| `src/render.rs` | Markdown to safe HTML |
| `src/store.rs` | Chats and settings as JSON files |
| `src/lang.rs` | English or Arabic for the app's own messages |
| `ui/` | The window: plain HTML, CSS and JavaScript, no framework. Every word is in `words.js` |

## Safety

This is a chat only. Both tools start with shell, files, browser, plugins and connected services switched off, in an empty folder. Trio refuses to start ChatGPT if a service connected to Codex could not be switched off, and stops a reply that tries to use a tool. API keys are removed from the environment, so a chat can never be billed to one.
