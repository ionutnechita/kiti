#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""An external kiti plugin in plain Python (standard library only).

Provides `pyacme.wordcount`: counts the lines, words and characters of a
text. It speaks kiti plugin protocol 1: one JSON-RPC 2.0 message per line
on stdin/stdout; anything on stderr ends up in kiti's log.
"""

import json
import sys

PROTOCOL = 1

PLUGINS = [
    {
        "name": "pyacme.wordcount",
        "description": "Count the lines, words and characters of a text.",
        "input": {
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
            "additionalProperties": False,
        },
        "output": {
            "type": "object",
            "properties": {
                "lines": {"type": "integer"},
                "words": {"type": "integer"},
                "chars": {"type": "integer"},
            },
        },
        "reusable": True,
    }
]


def send(msg):
    msg["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def fail(req_id, kind, message):
    codes = {"invalidInput": -32602, "retryable": -32001, "fatal": -32000}
    send({"id": req_id, "error": {"code": codes[kind], "message": message, "data": {"kind": kind}}})


def check(params):
    if params.get("plugin") != "pyacme.wordcount":
        return "fatal", "no plugin named %r here" % params.get("plugin")
    text = (params.get("input") or {}).get("text")
    if not isinstance(text, str):
        return "invalidInput", "`text` must be a string"
    return None


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except ValueError as e:
            send({"id": None, "error": {"code": -32700, "message": "parse error: %s" % e}})
            continue
        method, req_id = req.get("method"), req.get("id")
        if req_id is None:
            continue  # notifications (`cancel`): nothing long-running here
        params = req.get("params") or {}
        if method == "describe":
            send({"id": req_id, "result": {"protocol": PROTOCOL, "plugins": PLUGINS}})
        elif method in ("validate", "run"):
            problem = check(params)
            if problem:
                fail(req_id, *problem)
            elif method == "validate":
                send({"id": req_id, "result": None})
            else:
                text = params["input"]["text"]
                step = (params.get("context") or {}).get("step")
                print("counting for step %s" % step, file=sys.stderr)
                send({"method": "log", "params": {"level": "info", "message": "%d chars" % len(text)}})
                send({"id": req_id, "result": {
                    "lines": len(text.splitlines()),
                    "words": len(text.split()),
                    "chars": len(text),
                }})
        else:
            send({"id": req_id, "error": {"code": -32601, "message": "unknown method %r" % method}})


if __name__ == "__main__":
    main()
