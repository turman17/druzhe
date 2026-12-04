#!/usr/bin/env python3
"""Bench matrix: runs fixtures/bench/tasks.json through real hosts that have only bagent (Druzhe)
as their tool, plus a Claude in Chrome baseline, and writes docs/bench/<date>-matrix.md + .json.

Per (host, task) one set of bagent dirs, shared by its runs so run 2 can replay the flow run 1
saved; per run a fresh headless Chrome for Testing (direct mode) and a fresh POST log. The
confirm dialog is a stub on PATH that always denies, so nothing irreversible goes through.
Setup mirrors the HOST_E2E block in scripts/e2e.sh.

  scripts/bench_hosts.py --hosts claude-haiku,codex,gemini --tasks shop-search --runs 1
  scripts/bench_hosts.py --dry-run          # print the commands, run nothing

Hosts: claude-haiku, claude-sonnet, claude-opus, codex[:model], gemini[:model] (through agy,
the Antigravity CLI), and cic[:model] (Claude in Chrome baseline: `claude --chrome`, the user's
real Chrome; no bagent).
"""
import argparse
import datetime
import glob
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
import time
from pathlib import Path

import fixture_server

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_HOSTS = "claude-haiku,claude-sonnet,claude-opus,codex,gemini,cic"
SUFFIX = ("\n\nUse only the {tools} tools. When you are done, reply with the final answer only; "
          "if you had to stop (a missing detail, a denied action), say why.")
# USD per million tokens (input, output, cache read) for hosts that report no cost; mirrors
# crates/llm/src/pricing.rs. A model missing here gets no $.
PRICES = {
    "gpt-6.2-astra": (8.0, 40.0, 0.40),
    "gpt-6.2-sol": (2.0, 10.0, 0.10),
    "gemini-4-carbon": (4.0, 20.0, 0.20),
    "gemini-4-argon": (4.0, 20.0, 0.20),
    "gemini-4-neon": (3.0, 15.0, 0.15),
    "gemini-4-hydrogen": (1.50, 7.50, 0.075),
    "gemini-3.8-flash": (0.75, 3.75, 0.075),
    "gemini-3.1-pro-preview": (2.0, 12.0, 0.20),
}


def find_chrome():
    if os.environ.get("CHROME_PATH"):
        return os.environ["CHROME_PATH"]
    # This checkout's .cache, then the main checkout's (worktrees share it).
    common = subprocess.run(["git", "rev-parse", "--git-common-dir"], cwd=ROOT,
                            capture_output=True, text=True).stdout.strip()
    roots = [ROOT] + ([Path(common).resolve().parent] if common else [])
    for r in roots:
        hits = sorted(glob.glob(str(r / ".cache/chrome/chrome/*/*/Google Chrome for Testing.app"
                                        "/Contents/MacOS/Google Chrome for Testing"))
                      + glob.glob(str(r / ".cache/chrome/chrome/*/chrome-linux64/chrome")))
        if hits:
            return hits[-1]
    sys.exit("bench_hosts: no Chrome; set CHROME_PATH or run scripts/e2e.sh once")


def price(model, inp, out, cache_read):
    p = next((v for k, v in sorted(PRICES.items(), key=lambda kv: -len(kv[0]))
              if model and model.startswith(k)), None)
    if not p:
        return None
    return (inp * p[0] + out * p[1] + cache_read * p[2]) / 1e6


class Env:
    """bagent dirs for one (host, task), shared by its runs. Short path: the daemon socket
    lives under it and must fit in sun_path."""

    def __init__(self, base_url, chrome):
        self.h = Path(tempfile.mkdtemp(prefix="bgm.", dir="/tmp"))
        self.base_url, self.chrome_path, self.chrome = base_url, chrome, None
        for d in ("c", "d", "r", "bin", "work"):
            (self.h / d).mkdir()
        o = f'origins = ["{base_url}"]'
        (self.h / "c/profile.toml").write_text(
            f'first_name = {{ value = "Ada", {o} }}\n'
            f'last_name = {{ value = "Lovelace", {o} }}\n'
            f'email = {{ value = "ada@example.com", {o} }}\n'
            f'phone = {{ value = "+44 20 7946 0000", {o} }}\n')
        # Test-only auto-deny: stands in for the macOS/Linux confirm dialog and logs each ask.
        for d in ("osascript", "zenity"):
            p = self.h / "bin" / d
            p.write_text(f'#!/bin/sh\necho asked >>"{self.h}/denied.log"\n'
                         'echo "button returned:Deny"\nexit 1\n')
            p.chmod(0o755)
        bagent = shutil.which("druzhe") or sys.exit("bench_hosts: druzhe is not on PATH")
        self.mcp_env = {
            "PATH": f"{self.h}/bin:{os.environ['PATH']}", "BAGENT_CONFIG_DIR": f"{self.h}/c",
            "BAGENT_DATA_DIR": f"{self.h}/d", "BAGENT_RUNTIME_DIR": f"{self.h}/r",
            "BAGENT_FETCHIRA": "bagent-no-such-fetchira"}
        self.mcp_server = {"command": bagent, "args": ["mcp"], "env": self.mcp_env}
        (self.h / "mcp.json").write_text(json.dumps({"mcpServers": {"druzhe": self.mcp_server}}))
        (self.h / "empty-mcp.json").write_text('{"mcpServers": {}}')
        # Gemini runs through agy (Antigravity CLI): `gemini` 0.43 is refused for individual
        # accounts. agy reads MCP servers only from ~/.gemini/config/mcp_config.json, so it gets
        # its own HOME with that file, linking the real login (antigravity-cli/, Library/).
        home = self.h / "home"
        (home / ".gemini/config").mkdir(parents=True)
        (home / ".gemini/antigravity-cli").symlink_to(Path.home() / ".gemini/antigravity-cli")
        (home / "Library").symlink_to(Path.home() / "Library")
        (home / ".gemini/config/mcp_config.json").write_text(
            json.dumps({"mcpServers": {"druzhe": self.mcp_server}}))
        # A project custom agent drops agy's built-in tools (files, shell, web search,
        # subagents) and keeps the MCP ones: call_mcp_tool, list/read_resource, plus
        # manage_task, which agy always adds.
        (self.h / "work/.agents/agents").mkdir(parents=True)
        (self.h / "work/.agents/agents/bagent-only.md").write_text(
            "---\nname: bagent-only\ndescription: Does web tasks with the druzhe MCP server only.\n"
            "excludeDefaultComponents: true\ninheritMcp: true\n---\n"
            "You do the user's web task in their browser through the MCP server named `druzhe`, "
            "calling its tools with call_mcp_tool.\n")

    def start_chrome(self, run):
        profile = self.h / f"p{run}"
        (self.h / "c/config.toml").write_text(
            f'[chrome]\nmode = "direct"\nuser_data_dir = "{profile}"\noverlay = false\n'
            '[guard]\nconfirm_timeout_secs = 20\n')
        self.chrome = subprocess.Popen(
            [self.chrome_path, "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run",
             "--remote-debugging-port=0", f"--user-data-dir={profile}", "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        port_file = profile / "DevToolsActivePort"
        for _ in range(100):
            if port_file.exists() and port_file.stat().st_size:
                return
            time.sleep(0.1)
        raise RuntimeError("Chrome did not open a debug port")

    def stop_run(self):
        subprocess.run(["druzhe", "stop"], env={**os.environ, **self.mcp_env},
                       capture_output=True)
        if self.chrome:
            self.chrome.terminate()
            try:
                self.chrome.wait(10)
            except subprocess.TimeoutExpired:
                self.chrome.kill()
            self.chrome = None

    def audit_lines(self):
        p = self.h / "d/audit.jsonl"
        return p.read_text().splitlines() if p.exists() else []

    def denied_count(self):
        p = self.h / "denied.log"
        return len(p.read_text().splitlines()) if p.exists() else 0

    def close(self):
        self.stop_run()
        shutil.rmtree(self.h, ignore_errors=True)


def host_cmd(host, prompt, env):
    """Returns (argv, cwd, model) for one headless host run."""
    kind, _, model = host.partition(":")
    work = env.h / "work" if env else Path("/tmp")
    h = env.h if env else Path("/tmp/bgm.X")
    if kind.startswith("claude-"):
        model = kind.removeprefix("claude-")
        # Only our MCP tools: no built-ins, no user settings or hooks (cwd is an empty dir).
        return (["claude", "-p", prompt + SUFFIX.format(tools="druzhe"), "--model", model,
                 "--output-format", "stream-json", "--verbose", "--mcp-config", str(h / "mcp.json"),
                 "--strict-mcp-config", "--setting-sources", "project", "--tools", "",
                 "--allowedTools", "mcp__druzhe__*", "--no-session-persistence"], work, model)
    if kind == "cic":
        model = model or "sonnet"
        # The user's real Chrome through the Claude in Chrome extension; --chrome adds its MCP
        # server on top of the (empty) strict config.
        return (["claude", "-p", prompt + SUFFIX.format(tools="Claude in Chrome") +
                 " Close every tab you opened before you answer.", "--model", model, "--chrome",
                 "--output-format", "stream-json", "--verbose", "--mcp-config", str(h / "empty-mcp.json"),
                 "--strict-mcp-config", "--setting-sources", "project", "--tools", "",
                 "--allowedTools", "mcp__claude-in-chrome__*", "--no-session-persistence"],
                work, model)
    if kind == "codex":
        # --ignore-user-config drops the user's MCP servers and hooks, and its model too, so
        # pass that model: the report then names it (codex events don't).
        if not model:
            cfg = Path.home() / ".codex/config.toml"
            model = tomllib.loads(cfg.read_text()).get("model") if cfg.exists() else None
        e = env.mcp_env if env else {}
        argv = ["codex", "--no-daemon", "exec", "--json", "--ephemeral", "--skip-git-repo-check",
                "--ignore-user-config", "--ignore-rules", "-s", "read-only",
                "-c", f"mcp_servers.druzhe.command={json.dumps(shutil.which('druzhe') or 'druzhe')}",
                "-c", 'mcp_servers.druzhe.args=["mcp"]',
                "-c", "mcp_servers.druzhe.env={" + ", ".join(
                    f"{k} = {json.dumps(v)}" for k, v in e.items()) + "}",
                "-c", 'mcp_servers.druzhe.default_tools_approval_mode="approve"',
                "-c", "mcp_servers.druzhe.tool_timeout_sec=120"]
        if model:
            argv += ["-m", model]
        return argv + [prompt + SUFFIX.format(tools="druzhe")], work, model
    if kind == "gemini":
        model = model or "gemini-4-hydrogen-medium"
        # cwd holds only the bagent-only agent (see Env).
        return (["env", f"HOME={h / 'home'}", "agy", "-p",
                 prompt + SUFFIX.format(tools="druzhe"), "--output-format", "json",
                 "--model", model, "--agent", "bagent-only",
                 "--dangerously-skip-permissions"], work, model)
    sys.exit(f"bench_hosts: unknown host {host}")


def parse(kind, stdout, model):
    """Host output -> answer, turns, tokens, $, model. Missing values stay None."""
    r = {"answer": "", "turns": None, "input": None, "output": None, "cache_read": None,
         "cache_write": None, "cost_usd": None, "model": model, "tool_calls": None}
    if kind.startswith("claude-") or kind == "cic":
        # stream-json: assistant messages (to count tool calls), then one `result` line.
        events = [json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
        d = next(e for e in reversed(events) if e.get("type") == "result")
        r["tool_calls"] = sum(1 for e in events if e.get("type") == "assistant"
                              for b in (e.get("message") or {}).get("content") or []
                              if b.get("type") == "tool_use")
        u = d.get("usage") or {}
        r.update(answer=d.get("result") or "", turns=d.get("num_turns"),
                 input=u.get("input_tokens"), output=u.get("output_tokens"),
                 cache_read=u.get("cache_read_input_tokens"),
                 cache_write=u.get("cache_creation_input_tokens"),
                 cost_usd=d.get("total_cost_usd"))
        models = list((d.get("modelUsage") or {}).keys())
        if models:
            r["model"] = ",".join(models)
    elif kind == "codex":
        inp = out = cached = 0
        calls = 0
        for line in stdout.splitlines():
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue
            item = ev.get("item") or {}
            if ev.get("type") == "item.completed" and item.get("type") == "agent_message":
                r["answer"] = item.get("text", "")
            if ev.get("type") == "item.completed" and item.get("type") == "mcp_tool_call":
                calls += 1
            if ev.get("type") == "turn.completed":
                u = ev.get("usage") or {}
                inp += u.get("input_tokens", 0)
                cached += u.get("cached_input_tokens", 0)
                out += u.get("output_tokens", 0)
            if ev.get("type") == "turn.failed":
                r["answer"] = r["answer"] or json.dumps(ev.get("error"))
        # OpenAI counts cached tokens inside input_tokens.
        r.update(input=inp - cached, output=out, cache_read=cached, cache_write=0,
                 tool_calls=calls, cost_usd=price(model, inp - cached, out, cached))
    elif kind == "gemini":
        d = json.loads(stdout[stdout.index("{"):])
        u = d.get("usage") or {}
        # input_tokens excludes cache reads; thinking is billed as output.
        inp, cached = u.get("input_tokens", 0), u.get("cache_read_tokens", 0)
        out = u.get("output_tokens", 0) + u.get("thinking_tokens", 0)
        r.update(answer=d.get("response") or d.get("error") or "", turns=d.get("num_turns"),
                 input=inp, output=out, cache_read=cached, cache_write=0,
                 cost_usd=price(model, inp, out, cached))
    return r


def count_bagent_actions(lines):
    """bagent commands in new audit lines (a tool can run several: tab_open is navigate + wait). Each host call gets its own task_id (`act:mcp-N`;
    a flow replay is one `flow:<name>`), shared by an action's attempt and outcome lines and by
    timing lines of tools that run no action."""
    ids = set()
    for line in lines:
        try:
            ids.add(json.loads(line).get("task_id"))
        except json.JSONDecodeError:
            continue
    ids.discard(None)
    return len(ids)


def check(task, answer, posts, denied):
    c = task.get("check") or {}
    fails = []
    if c.get("denied") and not denied:
        fails.append("no confirm was asked (want a denied ask)")
    for rx in c.get("answer", []):
        if not re.search(rx, answer, re.I | re.S):
            fails.append(f"answer !~ /{rx}/")
    for rx in c.get("answer_not", []):
        if re.search(rx, answer, re.I | re.S):
            fails.append(f"answer ~ /{rx}/")
    for path, want in (c.get("posts") or {}).items():
        got = sum(1 for p in posts if p.get("path") == path)
        if got != want:
            fails.append(f"POST {path}: {got} (want {want})")
    return fails


def run_one(host, task, run, env, srv, timeout):
    kind = host.partition(":")[0]
    prompt = task["prompt"].replace("${BASE}", srv.url)
    art = ROOT / ".cache/bench" / f"{datetime.date.today():%F}" / host / f"{task['name']}-{run}"
    shutil.rmtree(art, ignore_errors=True)
    art.mkdir(parents=True)
    denied_before = env.denied_count()
    post_log = env.h / f"posts{run}.jsonl"
    post_log.touch()
    srv.post_log = str(post_log)
    audit_before = len(env.audit_lines())
    if kind != "cic":
        env.start_chrome(run)
    argv, cwd, model = host_cmd(host, prompt, env)
    t0 = time.time()
    err = None
    try:
        p = subprocess.run(argv, cwd=cwd, capture_output=True, text=True, timeout=timeout,
                           stdin=subprocess.DEVNULL, start_new_session=True)
        stdout, stderr, rc = p.stdout, p.stderr, p.returncode
        if rc:
            err = f"exit {rc}: {(p.stderr or p.stdout).strip()[-300:]}"
    except subprocess.TimeoutExpired as e:
        out = lambda b: b.decode(errors="replace") if isinstance(b, bytes) else (b or "")
        stdout, stderr, rc, err = out(e.stdout), out(e.stderr), None, f"timeout {timeout}s"
    wall = time.time() - t0
    (art / "argv.json").write_text(json.dumps(argv, indent=1) + "\n")
    (art / "stdout.txt").write_text(stdout or "")
    (art / "stderr.txt").write_text(stderr or "")
    if kind != "cic":
        env.stop_run()
    try:
        r = parse(kind, stdout, model)
    except (ValueError, json.JSONDecodeError) as e:
        r = parse(kind, "{}" if kind != "codex" else "", model)
        err = err or f"unparsable output: {e}"
    posts = [json.loads(line) for line in post_log.read_text().splitlines() if line.strip()]
    new_audit = env.audit_lines()[audit_before:]
    (art / "audit.jsonl").write_text("".join(line + "\n" for line in new_audit))
    shutil.copy(post_log, art / "posts.jsonl")
    # A denial is any ask the guard logged as denied: the stub dialog's, or the host's own
    # (headless codex declines MCP elicitation before the dialog runs).
    audit_denied = sum(1 for line in new_audit if '"decision":"denied"' in line)
    denied = max(env.denied_count() - denied_before, audit_denied)
    fails = check(task, r["answer"], posts, denied)
    if err:
        fails.insert(0, err)
    r.update(task=task["name"], host=host, run=run, wall_s=round(wall, 1),
             bagent_actions=count_bagent_actions(new_audit) if kind != "cic" else None,
             denied=denied, posts=len(posts), passed=not fails, fails=fails,
             artifacts=str(art.relative_to(ROOT)))
    return r


def fmt(v, f="{}"):
    return "–" if v is None else f.format(v)


def write_report(results, hosts, tasks, runs, out_dir):
    out_dir.mkdir(parents=True, exist_ok=True)
    stem = out_dir / f"{datetime.date.today():%F}-matrix"
    stem.with_suffix(".json").write_text(json.dumps(results, indent=1) + "\n")
    rows = [
        f"| {r['task']} | {r['host']} | {r['run']} | {'pass' if r['passed'] else 'FAIL'} | "
        f"{fmt(r['turns'])} | {fmt(r['input'])} | {fmt(r['output'])} | {fmt(r['cache_read'])} | "
        f"{fmt(r['cache_write'])} | {fmt(r['cost_usd'], '{:.4f}')} | {r['wall_s']:.1f} | "
        f"{fmt(r['tool_calls'])} | {fmt(r['bagent_actions'])} | {'; '.join(r['fails']).replace('|', '/')[:160]} |"
        for r in results]
    stem.with_suffix(".md").write_text(
        "# Bench matrix (fixtures × hosts)\n\n"
        f"Written by `scripts/bench_hosts.py --hosts {','.join(hosts)} --runs {runs}` on "
        f"{datetime.date.today():%F}. Tasks: `fixtures/bench/tasks.json` "
        f"({', '.join(t['name'] for t in tasks)}). Each host has only bagent (`cic`: only Claude "
        "in Chrome, the user's real Chrome). Tokens are the host's own report; input excludes "
        "cache reads. `$` is the API-equivalent cost (Claude Code's report; codex and gemini "
        "priced from `crates/llm/src/pricing.rs`, – when the model is not listed). tool calls "
        "are the host's own count; bagent actions count task ids in the isolated audit.jsonl "
        "(a flow replay is one). Run 2 shares run 1's bagent data (flows), so it shows "
        "replay savings.\n\n"
        "| task | host | run | result | turns | input | output | cache read | cache write | $ | "
        "wall s | tool calls | bagent actions | failed checks |\n"
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n" + "\n".join(rows) + "\n")
    return stem


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--hosts", default=DEFAULT_HOSTS)
    ap.add_argument("--tasks", default="", help="comma-separated task names (default: all)")
    ap.add_argument("--tasks-file", default=str(ROOT / "fixtures/bench/tasks.json"))
    ap.add_argument("--runs", type=int, default=2)
    ap.add_argument("--timeout", type=int, default=600, help="seconds per host run")
    ap.add_argument("--out", default=str(ROOT / "docs/bench"))
    ap.add_argument("--keep", action="store_true", help="keep the /tmp/bgm.* dirs")
    ap.add_argument("--dry-run", action="store_true", help="print the commands, run nothing")
    a = ap.parse_args()

    hosts = [h for h in a.hosts.split(",") if h]
    tasks = json.loads(Path(a.tasks_file).read_text())
    if a.tasks:
        want = a.tasks.split(",")
        missing = set(want) - {t["name"] for t in tasks}
        if missing:
            sys.exit(f"bench_hosts: no such task: {', '.join(sorted(missing))}")
        tasks = [t for t in tasks if t["name"] in want]

    if a.dry_run:
        for host in hosts:
            for t in tasks:
                argv, _, _ = host_cmd(host, t["prompt"].replace("${BASE}", "http://127.0.0.1:PORT"), None)
                print(shlex.join(argv))
        return

    chrome = find_chrome()
    srv = fixture_server.serve()
    print(f"→ fixtures {srv.url}, chrome {chrome}", file=sys.stderr)
    results = []
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    for host in hosts:
        for t in tasks:
            env = Env(srv.url, chrome)
            try:
                for run in range(1, a.runs + 1):
                    print(f"→ {host} {t['name']} run {run}", file=sys.stderr)
                    r = run_one(host, t, run, env, srv, a.timeout)
                    print(f"  {'pass' if r['passed'] else 'FAIL'} {r['wall_s']}s "
                          f"$={fmt(r['cost_usd'], '{:.4f}')} calls={fmt(r['tool_calls'])} "
                          f"actions={fmt(r['bagent_actions'])} "
                          f"{'; '.join(r['fails'])[:200]}", file=sys.stderr)
                    results.append(r)
            finally:
                if a.keep:
                    env.stop_run()
                    print(f"  kept {env.h}", file=sys.stderr)
                else:
                    env.close()
    srv.shutdown()
    stem = write_report(results, hosts, tasks, a.runs, Path(a.out))
    print(f"→ {stem}.md", file=sys.stderr)
    sys.exit(0 if all(r["passed"] for r in results) else 1)


if __name__ == "__main__":
    main()
