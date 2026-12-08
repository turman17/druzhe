# CLI

```sh
druzhe [--json] daemon                     # run the daemon in the foreground
druzhe mcp                                 # MCP server on stdio (see above)
druzhe ui [--port N] [--no-open]           # daemon plus the local dashboard; prints its URL
druzhe status | stop                       # daemon and connection status; stop the daemon
druzhe attach [--ws URL | --port N | --user-data-dir DIR | --extension] [--tab ID]
druzhe tabs
druzhe setup                               # install the native messaging host for the extension
druzhe snapshot [-i] [-c] [-s SELECTOR] [-d DEPTH]
druzhe act click @e3                       # one guarded action: click, fill, type, select, check, upload, press, scroll, navigate, wait
druzhe act click "text=[IMAGE HERE]"       # TARGET: @e3, a CSS selector, text=… or //xpath; prints what changed
druzhe act wait "text=Saved"               # ms, load, idle, text=… or url=…
druzhe read [TARGET]                       # page text, or one ref, CSS selector, text=… or //xpath
druzhe flow list | show NAME | export NAME [-o FILE] | import FILE | delete NAME
druzhe flow run NAME [--var k=v] [--allow ORIGIN,...]
druzhe run TASK [--flow NAME] [--var k=v] [--allow ORIGIN,...] [--tier-top M] [--tier-cheap M] [--no-overlay] [--record]
druzhe bench TASKS.toml [--out DIR]        # run each task N times and write a cost report (default DIR: docs/bench)
druzhe config path | show
druzhe update [--check] [--yes]            # update to the latest release, the way Druzhe was installed
```

`--json` prints raw JSON responses. Most commands start the daemon on demand, so they need no setup.

`druzhe update` asks GitHub for the latest release and, if it is newer, installs it the way this
binary was installed: Homebrew runs `brew upgrade druzhe`; install.sh (`~/.local/bin` or `BIN_DST`)
downloads that release's install.sh and installs the checksum-verified binary; npm needs nothing
(npx fetches the latest on its next run); cargo prints the `cargo install` command. Then it stops the
running daemon, so the next command starts the new binary; agents' MCP servers use it once they
reconnect. `--check` only prints both versions; `--yes` installs without asking.

```toml
[updates]
check = true          # ask GitHub at most once a day; false: never
auto_install = false  # install a new release by itself while nothing runs, then say so
```

Uploads read only from the directories in `config.toml`, and origins are allowed by `[guard] allowlist`:

```toml
[guard]
allowlist = ["example.com", "*.example.org"]   # empty: any http(s) origin
upload_dirs = ["~/Documents/cv"]               # empty: refused until you allow a folder
```

Config lives in `~/.config/browser-agent/` and data in `~/.local/share/browser-agent/`, or the
`BAGENT_CONFIG_DIR` and `BAGENT_DATA_DIR` overrides.
