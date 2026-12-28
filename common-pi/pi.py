#!/usr/bin/python3 -B
"""Synthetic Pi RPC peer for the three development runners."""
import http.client
import json
import os
import re
import resource
import sys
import time


def report(port, endpoint, body):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=90)
    try:
        connection.request("POST", "/fixture/" + endpoint, json.dumps(body))
        response = connection.getresponse()
        assert response.status == 200
        return json.loads(response.read())
    finally:
        connection.close()


def send(**fields):
    print(json.dumps(fields, separators=(",", ":")), flush=True)


def main():
    assert __debug__ and sys.platform == "linux" and "--mode" in sys.argv
    for line in sys.stdin:
        req = json.loads(line)
        if req["type"] != "prompt":
            continue
        match = re.search(r"pipe-study (pi[0-9]{2}) port=([0-9]{4,5})", req["message"])
        aid, port = match[1], int(match[2])
        assert 1024 <= port <= 65535
        send(type="response", command="prompt", id=req.get("id"), success=True)
        config = report(port, "ready", dict(aid=aid, pid=os.getpid()))
        start = config["start"]
        chunks = [f"{aid}/{i:04d}." for i in range(2000)]
        stamps, controls = [], []
        for i, text in enumerate(chunks):
            wait = start + i * 10_000_000 - time.monotonic_ns()
            if wait > 0:
                time.sleep(wait / 1e9)
            if config["tools"] and i in (400, 800, 1200, 1600):
                for phase in ("start", "end"):
                    if config["gate"] and i == 400 and phase == "end":
                        # Waiting before the timestamp keeps the gate out of end delivery time.
                        assert report(port, "after-drop", dict(aid=aid))["dropped"]
                    controls.append(time.monotonic_ns())
                    send(type="tool_execution_" + phase, toolName=f"read_{i}",
                         toolCallId=f"{aid}-{i}")
            stamps.append(time.monotonic_ns())
            send(type="message_update", assistantMessageEvent=dict(type="text_delta", delta=text))
        used = resource.getrusage(resource.RUSAGE_SELF)
        report(port, "emitted", dict(aid=aid, stamps=stamps, controls=controls,
                                     cpu_s=used.ru_utime + used.ru_stime))
        send(type="message_end", message=dict(role="assistant", stopReason="stop",
             content=[dict(type="text", text="".join(chunks))]))
        send(type="agent_end")
        send(type="agent_settled")


if __name__ == "__main__":
    main()
