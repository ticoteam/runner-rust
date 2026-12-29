"""Isolated Pi protocol fixture. Only the history test persists a synthetic turn count."""
import json
import os
import sys


def send(**row):
    print(json.dumps(row), flush=True)


def advance_history(thread):
    # Never write a prompt. A new interpreter can only recover this counter
    # from a previous fixture in the same home and with the same thread.
    import tempfile
    import uuid

    name = "pi-" + str(uuid.UUID(thread)) + ".json"
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        previous = 0
    else:
        with os.fdopen(fd) as source:
            previous = json.loads(source.read(128))["turns"]
            assert type(previous) is int and 0 < previous < 10000
    with tempfile.NamedTemporaryFile(mode="w", dir=".", delete=False) as dest:
        json.dump({"turns": previous + 1}, dest)
    os.replace(dest.name, name)
    return f"Synthetic turn {previous + 1}"


def main():
    # A successful reply witnesses launcher isolation and the adapter's actual argv.
    assert sys.flags.isolated and sys.flags.dont_write_bytecode
    allowed = {"HOME", "TMPDIR", "LC_CTYPE"}
    if "HUB_WORKSPACE" in os.environ:
        allowed.update({"HUB_WORKSPACE", "TICO_PROJECTS_DIR"})
        assert os.environ["HUB_WORKSPACE"] == os.environ["TICO_PROJECTS_DIR"] == os.getcwd()
    assert set(os.environ) <= allowed
    assert os.environ["HOME"] == os.environ["TMPDIR"] == os.getcwd()
    args = sys.argv[1:]
    assert args[:4] == ["--mode", "rpc", "--provider", "openrouter"]
    assert args[4] == "--model" and args[5] in ("fixture", "synthetic")
    level = args[7]
    assert level in ("low", "high", "max")
    assert args[6:11] == ["--thinking", level, "--tools",
                         "read,bash,edit,write,grep,find,ls,tool_search", "--session-id"]
    assert args[11] and args[12:] == ["--session-dir", ".", "--approve"]
    held = False
    for line in sys.stdin:
        frame = json.loads(line)
        op = frame["type"]
        if op == "set_thinking_level":
            assert not held and set(frame) == {"type", "level"}
            assert frame["level"] in ("low", "high", "max") and frame["level"] != level
            level = frame["level"]
            send(type="response", command=op, success=True)
            continue
        if op == "clear_queue":
            send(type="response", command=op, id=frame.get("id"), success=True)
            continue
        if op == "compact":
            assert not held
            send(type="response", command=op, id=frame["id"], success=True)
            send(type="compaction_end", reason="manual", result={})
            continue
        if op == "abort":
            send(type="response", command=op, id=frame.get("id"), success=True)
            send(type="agent_end")
            send(type="agent_settled")
            held = False
            continue
        assert frame["id"] and frame["message"]
        if held:
            assert op == "steer" and frame["message"].endswith("\n\n: continue")
            held = False
        else:
            assert op == "prompt"
            held = "hold-for-pi-measurement" in frame["message"]
        send(type="response", command=op, id=frame["id"], success=True)
        if held:
            send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": "Synthetic "})
            continue
        answer = "Synthetic reply"
        if "fixture-paced-2000" in frame["message"]:
            import re
            import time
            controls = re.search(r"fixture-paced-2000-tools-(\d{1,2})\b", frame["message"])
            if controls:
                slot = int(controls[1])
                assert slot < 30
                time.sleep(slot * 0.007)
            base = time.monotonic_ns()
            for n in range(2000):
                wait = base + n * 10_000_000 - time.monotonic_ns()
                if wait > 0:
                    time.sleep(wait / 1e9)
                if controls and n in (400, 800, 1200, 1600):
                    def tool(phase):
                        return dict(type="tool_execution_" + phase, toolCallId=f"pair-{n}",
                                    toolName=f"fixture_{n}_{time.time_ns()}")

                    if "python-buffered" in frame["message"]:
                        print(json.dumps(tool("start")) + "\n" + json.dumps(tool("end")), flush=True)
                    else:
                        send(**tool("start"))
                        if "python-delayed" in frame["message"]:
                            time.sleep(0.2)
                            base += 200_000_000
                        send(**tool("end"))
                late = time.monotonic_ns() - base - n * 10_000_000
                marker = f"{n}:{late}:{time.time_ns()}|"
                send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": marker})
        if "fixture-effort" in frame["message"]:
            answer = f"Synthetic effort {level}"
        if "fixture-history-count" in frame["message"]:
            # A valid-looking message containing invalid UTF-8 must be discarded.
            sys.stdout.buffer.write(b'{"type":"agent_settled","reason":"\xff"}\n')
            answer = advance_history(args[11])
        send(type="message_end", message={"role": "assistant", "stopReason": "stop",
                                          "content": [{"type": "text", "text": answer}]})
        send(type="agent_end")
        send(type="agent_settled")


if __name__ == "__main__":
    main()
