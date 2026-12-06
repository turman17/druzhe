# Druzhe privacy policy

Last updated: 2026-12-05

Druzhe is a browser agent that runs on your own computer. The Chrome extension is the Chrome side
of it: it lets the Druzhe program on the same machine read and act in the tabs you allow.

## What the extension handles
- **Page content of tabs Druzhe may use** (tabs it opened, tabs you attached, or every tab if you
  turn on "Any tab"): the accessibility tree, text, screenshots and network requests the agent
  needs to do your task, through Chrome's debugger API.
- **Requests held for your approval**: the method, address and readable form fields of a request
  an action would send, shown to you before it is sent. Values from your profile are masked and
  password- or token-like fields are hidden.
- **Settings**: the "Any tab" switch (`chrome.storage.local`) and which tabs you attached
  (`chrome.storage.session`, cleared when Chrome closes).

## Where it goes
All of it goes to one place: the Druzhe program on your computer, over Chrome's native messaging
(a local pipe, not the network). The extension makes no network requests of its own, has no
analytics, and sends nothing to us.

What the Druzhe program then does depends on how you run it:
- **Inside Claude, Codex, ChatGPT or Gemini (MCP)**: page content the agent reads is sent to that
  AI provider as part of your conversation, under their terms and your account.
- **Standalone with your own API keys**: page content is sent to the model providers you configure.
- **Replaying a saved flow**: no AI provider is called.

Flows, run history, audit logs and your profile values stay on your computer, in Druzhe's data
directory. Profile values are never shown to the model; Druzhe fills them in locally.

## Update checks
The Druzhe program (not the extension) asks GitHub at most once a day whether a newer release is out:
one anonymous request to `https://github.com/turman17/druzhe/releases/latest`, with nothing about you
or your use in it. The answer is kept in Druzhe's data directory. Turn it off with `check = false`
under `[updates]` in `config.toml`, or in the dashboard's Settings › Updates; then Druzhe makes no
such request. `druzhe update` and "Check now" ask when you run them.

## What it never does
- Sell or share your data, or use it for advertising or credit decisions.
- Act in tabs you have not allowed.
- Submit, publish, pay or delete without asking you first.

## Contact
Questions and requests: open an issue at the project's GitHub repository.
