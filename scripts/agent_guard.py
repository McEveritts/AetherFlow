#!/usr/bin/env python3
"""Refuse two kinds of shell command that cost coding agents hours and find nothing.

Claude Code (.claude/settings.json) and Antigravity (.agents/hooks.json) call this before a
shell command runs, with a JSON description of the command on stdin.

1. A recursive grep over a folder that holds build output. frontend-rs/target alone can grow
   past 100 GB, and one such grep has taken an hour.
2. A loop that waits until `pgrep -f WORDS` finds nothing, while WORDS are also on the command
   line of the loop itself. On Linux it never ends.

The answer names the better command. Everything else passes without a word, and so does anything
this script cannot read for certain: it is a speed aid, not a security check. It never approves a
command, because that would skip a question the person expects to be asked.

Turn it off with AGENT_GUARD=off. Try it by hand:
    python3 scripts/agent_guard.py --explain 'grep -rn needle .'
"""

import os
import sys
# The other imports are inside the functions. Most commands never get there, and importing takes
# longer than all the rest.

MAX_COMMAND = 32_000  # longer commands are generated text; reading them costs more than it saves
MAX_FOLDERS = 200     # subfolders of a search path that are looked at
# Folders that a search should skip, and what they contain. A source folder named "target" has no
# such file, and .git is only a small file in a second worktree.
BUILD_OUTPUT = {"target": ".rustc_info.json", "node_modules": "", ".git": "objects"}
PGREP_FINDS_PARENTS = sys.platform.startswith("linux")  # on macOS and BSD it leaves them out

OPERATORS = "();<>|&\n"
KEYWORDS = {"if", "then", "elif", "else", "do", "while", "until", "!", "{", "time"}
ONLY_THE_SHELL_KNOWS = set("$`*?[{~")  # what a path with one of these stands for
GREP_SHORT = "EFGPivwxcLloqsbHhnTUzZaIrR0123456789e:f:m:A:B:C:d:D:"
GREP_LONG = ["recursive", "dereference-recursive", "include=", "exclude=", "exclude-dir=", "regexp=", "file=",
             "max-count=", "context=", "ignore-case", "line-number", "files-with-matches", "no-messages"]


def worth_reading(request):
    """Look for a pgrep, or for an option with r or R after a grep, in the raw request."""
    return b"pgrep" in request or any(
        word[:1] == b"-" and b"r" in word.lower() for word in request.partition(b"grep")[2].split())


def split(text):
    """Return the simple commands in shell text as lists of words. Each operator is a list of its own."""
    import re
    import shlex
    lexer = shlex.shlex(text.replace("\\\n", " "), posix=True, punctuation_chars=OPERATORS)
    lexer.whitespace, lexer.whitespace_split, lexer.commenters = " \t\r", True, ""
    commands, file_follows = [[]], False
    for token in lexer:
        if file_follows:
            file_follows = False
        elif not token or token.strip(OPERATORS):
            commands[-1].append(token)
        elif "<" in token or ">" in token:  # leave out the redirection, with its number and its file
            if commands[-1] and commands[-1][-1].isdigit():
                commands[-1].pop()
            file_follows = True
        else:
            commands += [[operator] for operator in re.findall(r"&&|\|\||[\s\S]", token)] + [[]]
    return [words for words in commands if words]


def build_output(top):
    """Return the names of the BUILD_OUTPUT folders in `top` and one level below it."""
    folders = [top]
    try:
        with os.scandir(top) as listing:
            folders += [entry.path for entry in listing if entry.is_dir(follow_symlinks=False)][:MAX_FOLDERS]
    except OSError:
        pass
    return {name for folder in folders for name, content in BUILD_OUTPUT.items()
            if os.path.exists(os.path.join(folder, name, content))
            and not os.path.islink(os.path.join(folder, name))}


def wasted_folders(words, folder):
    """Return the names of the folders that one grep would read for nothing."""
    from fnmatch import fnmatchcase
    import getopt
    options, paths = getopt.gnu_getopt(words[1:], GREP_SHORT, GREP_LONG)
    names = {name for name, _ in options}
    if not names & {"-r", "-R", "--recursive", "--dereference-recursive"} or "#" in words:
        return set()
    if not names & {"-e", "-f", "--regexp", "--file"}:
        if not paths:
            return set()
        paths = paths[1:]  # the first is the pattern
    found = set()
    for path in paths or ["."]:
        if ONLY_THE_SHELL_KNOWS & set(path) or not (folder or path.startswith("/")):
            return set()
        path = os.path.normpath(os.path.join(folder or "/", path))
        if not BUILD_OUTPUT.keys() & set(path.split("/")):  # else it is searched on purpose
            found |= build_output(path)
    excluded = [part for name, value in options if name == "--exclude-dir" for part in value.strip("{}").split(",")]
    return {name for name in found if not any(fnmatchcase(name, pattern) for pattern in excluded)}


def check_grep(commands, folder):
    """Return why a recursive grep should not run, or None."""
    found, outer = set(), []
    for words in commands:
        while words and words[0] in KEYWORDS:
            words = words[1:]
        if words == ["("]:
            outer.append(folder)
        elif words == [")"]:  # a `cd` inside ( ) is over
            folder = outer.pop() if outer else None
        elif words[:1] == ["cd"]:
            target = words[1] if len(words) == 2 and not ONLY_THE_SHELL_KNOWS & set(words[1]) else "-"
            folder = os.path.join(folder or "", target) if target != "-" else None
            if folder and not folder.startswith("/"):
                folder = None
        elif words[:1] == ["grep"]:
            found |= wasted_folders(words, folder)
    if not found:
        return None
    return ("This recursive grep would also read build output, which can take up to an hour. Use `git grep -n "
            "PATTERN`, which reads only the tracked files, or add %s. To search such a folder, name it as the "
            "search path." % " ".join("--exclude-dir=" + name for name in sorted(found)))


def check_wait(commands, text):
    """Return why a wait loop should not run, or None."""
    import re
    for start, words in enumerate(commands):
        if words[0] not in ("while", "until"):
            continue
        end = next((i for i in range(start, len(commands)) if commands[i][0] == "do"), len(commands))
        # `until A && ! pgrep` needs both. Every other combination may have a second way out.
        *others, last = [words[1:]] + commands[start + 1:end]
        if last in ([";"], ["\n"]) and others:
            *others, last = others
        if words[0] == "until":
            if last[:1] != ["!"] or any(part[0] in ("||", "|", "&", ";", "\n") for part in others):
                continue
            last = last[1:]
        elif others:
            continue
        body = [word for part in commands[end:] for word in part]
        body = body[:body.index("done")] if "done" in body else []
        options, pattern = last[1:-1], last[-1] if last else ""
        if (last[:1] == ["pgrep"] and "sleep" in body and not {"break", "exit", "return"} & set(body)
                and "f" in "".join(options) and all(re.fullmatch("-[aflcinou]+", option) for option in options)
                and "$" not in pattern and re.search(pattern, text)):
            return ("This loop can never end: `pgrep -f` also finds the shell that runs the loop, because %r is part "
                    "of its command line. Save the process id when you start the job (`cmd > job.log 2>&1 & echo $! > "
                    "job.pid`) and wait with `while kill -0 \"$(cat job.pid)\" 2>/dev/null; do sleep 2; done`, or have "
                    "the job write its exit code to a file and wait for that file." % pattern)
    return None


def decide(text, folder, own_shell):
    """Return why this command should not run, or None.

    `own_shell`: the tool runs `bash -c TEXT`, so pgrep sees TEXT. Antigravity types it into a terminal.
    """
    if len(text) > MAX_COMMAND or "grep" not in text:
        return None
    try:
        commands = split(text.partition("<<")[0])  # what follows is mostly the text of a here-document
        return own_shell and PGREP_FINDS_PARENTS and check_wait(commands, text) or check_grep(commands, folder)
    except Exception:  # an open quote, say, or an option it does not know
        return None


def answer(request):
    """Turn a hook request into a hook reply; None means no opinion."""
    if "toolCall" in request:  # Antigravity
        call = request["toolCall"]
        reason = call["name"] == "run_command" and decide(call["args"]["CommandLine"], request.get("cwd"), False)
        return {"decision": "deny", "reason": reason} if reason else None
    reason = request["tool_name"] == "Bash" and decide(request["tool_input"]["command"], request.get("cwd"), True)
    return {"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
                                   "permissionDecisionReason": reason}} if reason else None


def main():
    if sys.argv[1:2] == ["--explain"] and len(sys.argv) == 3:
        print(decide(sys.argv[2], os.getcwd(), True) or "no opinion")
    elif len(sys.argv) > 1 or sys.stdin.isatty():
        print(__doc__.strip())
    elif os.environ.get("AGENT_GUARD", "").lower() not in ("off", "0", "false", "no"):
        request = sys.stdin.buffer.read()
        if not worth_reading(request):
            return
        import json
        try:
            reply = answer(json.loads(request))
        except Exception:  # a broken guard must never stop work
            return
        if reply:
            print(json.dumps(reply))


if __name__ == "__main__":
    main()
