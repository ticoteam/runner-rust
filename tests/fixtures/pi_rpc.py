"""Isolated Pi protocol fixture. No provider, shell, persistence or network access."""
import json
import os
import sys


def send(**row):
    print(json.dumps(row), flush=True)


def main():
    # A successful reply witnesses launcher isolation and the adapter's actual argv.
    assert sys.flags.isolated and sys.flags.dont_write_bytecode
    assert set(os.environ) <= {"HOME", "TMPDIR", "LC_CTYPE"}
    assert os.environ["HOME"] == os.environ["TMPDIR"] == os.getcwd()
    args = sys.argv[1:]
    assert args[:4] == ["--mode", "rpc", "--provider", "openrouter"]
    assert args[4] == "--model" and args[5] in ("fixture", "synthetic")
    assert args[6:11] == ["--thinking", "low", "--tools",
                         "read,bash,edit,write,grep,find,ls,tool_search", "--session-id"]
    assert args[11] and args[12:] == ["--session-dir", ".", "--approve"]
    held = False
    for line in sys.stdin:
        frame = json.loads(line)
        op = frame["type"]
        if op == "abort":
            send(type="response", command=op, id=frame["id"], success=True)
            send(type="agent_end")
            send(type="agent_settled")
            held = False
            continue
        assert frame["id"] and frame["message"]
        if held:
            assert op == "steer" and frame["message"] == "continue"
            held = False
        else:
            assert op == "prompt"
            held = "hold-for-pi-measurement" in frame["message"]
        send(type="response", command=op, id=frame["id"], success=True)
        if held:
            send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": "Synthetic "})
            continue
        send(type="message_end", message={"role": "assistant", "stopReason": "stop",
                                          "content": [{"type": "text", "text": "Synthetic reply"}]})
        send(type="agent_end")
        send(type="agent_settled")


if __name__ == "__main__":
    main()
