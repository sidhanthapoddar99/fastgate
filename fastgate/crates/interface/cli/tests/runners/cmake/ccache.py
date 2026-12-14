#!/usr/bin/env python3
"""A stand-in for ccache's preprocessor mode, with the settings that fastgate gives it."""
import hashlib, json, os, subprocess, sys

words = sys.argv[1:]
if words[:1] == ["--version"]:
    print("ccache version 4.14.4 (stand-in)")
    sys.exit()

env = os.environ
prefix = env.get("CCACHE_PREFIX", "").split()


def alone():
    sys.exit(subprocess.run(prefix + words).returncode)


def log(what):
    if env.get("CCACHE_STATSLOG"):
        own = {name: value for name, value in env.items() if name.startswith("CCACHE_")}
        with open(env["CCACHE_STATSLOG"], "a") as file:
            file.write(json.dumps({"did": what, "source": source, "env": own}) + "\n")


def below(word):
    base = env.get("CCACHE_BASEDIR")
    for flag in ("-I", ""):
        if base and word.startswith(flag + base + "/"):
            return flag + os.path.relpath(word[len(flag):], os.getcwd())
    return word


def after(flag):
    return words[words.index(flag) + 1]


if "-c" not in words or env.get("CCACHE_DISABLE"):
    alone()
source, made, listed = after("-c"), after("-o"), after("-MF")
words = [words[0]] + [below(word) for word in words[1:]]
taken = {"-c", "-o", "-MD", "-MT", "-MF"}
kept = [word for at, word in enumerate(words) if word not in taken and words[at - 1] not in {"-o", "-MT", "-MF"}]
comments = ["-C"] if env.get("CCACHE_COMMENTS") else []
text = subprocess.run(kept + comments + ["-E"], capture_output=True)
if text.returncode:
    alone()
options = [word for word in kept if not word.startswith(("-I", "-D"))]
key = text.stdout + "\0".join([env.get("CCACHE_NAMESPACE", ""), *options]).encode()
at = os.path.join(env["CCACHE_DIR"], hashlib.sha256(key).hexdigest())
os.makedirs(env["CCACHE_DIR"], exist_ok=True)
if os.path.exists(at):
    log("hit")
    for end, to in (("", made), (".d", listed)):
        with open(at + end, "rb") as kept, open(to, "wb") as file:
            file.write(kept.read().replace(b"@MADE@", made.encode()))
    sys.exit()
log("miss")
ended = subprocess.run(prefix + words).returncode
if ended:
    sys.exit(ended)
for end, name in ((".d", listed), ("", made)):
    with open(name, "rb") as file, open(at + end, "wb") as kept:
        data = file.read()
        kept.write(data.replace(made.encode(), b"@MADE@") if end else data)
