# Mistral Vibe as an AI backend

Craft Anything can drive the installed `vibe` program (Mistral Vibe) as a builder, in its
programmatic mode: `vibe -p` reads the message from stdin (or `--prompt-file` from a file),
`--output streaming` writes one JSON value per line, `--auto-approve` lets a builder run
unattended, `--resume <uuid>` continues a saved session, and `--max-price <usd>` caps what a run
may spend (used for the project's spending limit, R5.3). Vibe owns its provider connections and
sign-in: run `vibe` once in a terminal and sign in, or set `MISTRAL_API_KEY`. Craft Anything
never sees or handles your account.

**Tool server.** Vibe reads MCP servers from its `config.toml` files, not from command-line
flags, so a build relies on the registration in the user config, `~/.vibe/config.toml` (or
`$VIBE_HOME/config.toml`):

```toml
[mcp_servers.craft-anything]
transport = "stdio"
command = "craft-anything-cli"
args = ["mcp"]
```

`craft-anything-cli setup vibe` writes exactly this entry (an existing entry for our server is
updated, anything else in the file is kept). Before a build starts, Craft Anything checks that
the `craft-anything-cli` the entry names can start; if it can't, the build stops with the fix.
If you prefer the array-of-tables form, the equivalent is:

```toml
[[mcp_servers]]
name = "craft-anything"
transport = "stdio"
command = "craft-anything-cli"
args = ["mcp"]
```

## Desktop

1. Open **Settings → AI → Detect**, then add **Mistral Vibe**.
2. If needed, choose the local program, or enter its full path (e.g. the `vibe.exe` of a
   `pipx`/`uv tool` install) in **Program**.
3. Choose a model alias and a thinking depth if you want to pin them (`--model`, `--thinking`);
   the defaults leave both to Vibe's own `active_model`.

## Notes

- Runs need a Vibe new enough to have programmatic mode (`--prompt`, `--output`,
  `--auto-approve`, `--resume` in `vibe --help`); older builds are refused before they start.
- A builder runs with `--auto-approve`, so Vibe's own approval policy is bypassed for that run;
  Craft Anything's consent and approval tools still run through the MCP server.
- Questions about a build run without `--auto-approve` (a tool call that would ask is denied)
  and without `--resume`, so the builder's session is left unchanged.
- The stream parser reads the documented streaming shapes (messages with `content` parts,
  `tool_call`/`tool_result`, a closing `result`, and `usage`); it has not yet been verified
  against a live `--output streaming` run.
