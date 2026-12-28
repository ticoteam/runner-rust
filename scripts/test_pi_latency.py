"""Parser controls for paced Python children, with invented timestamps."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest

from pi_latency import Sample


def replay(first, *, lag=500_000, duplicate=False):
    sample, trace = Sample(), io.BytesIO()
    start = 0
    widths = [first] + [10] * ((2000 - first) // 10)
    if sum(widths) < 2000:
        widths.append(2000 - sum(widths))
    for seq, width in enumerate(widths, 1):
        stamps = [1_000_000 + i * 1_000 for i in range(start, start + width)]
        text = "".join(f"{start + i}:0:{at}|" for i, at in enumerate(stamps))
        if duplicate and seq == 1:
            text = text.replace("1:0:", "0:0:", 1)
        sent = stamps[-1] + lag + 200_000
        event = {"kind": "delta", "seq": seq, "payload": {"text": text}}
        sample.accept("job0", {"events": [event]}, sent + 300_000)
        trace.write(b"PACE " + json.dumps([0, sent, [[seq, 200_000]]]).encode() + b"\n")
        start += width
    row = {"round": 1, "turns": 1}
    with tempfile.TemporaryDirectory() as root, contextlib.chdir(root):
        sample.finish(trace, row)
        raw = json.loads(Path("samples/pi-1-1.json").read_text())["samples"]
    return row, raw


class FirstOutput(unittest.TestCase):
    def test_each_marker_has_its_own_clock(self):
        for width in [1, 4, 7]:
            with self.subTest(width=width):
                row, raw = replay(width)
                self.assertEqual(row["first_row_width"], [width] * 4)
                self.assertEqual(row["fragments"], 2000)
                self.assertEqual([entry[1] for entry in raw], list(range(2000)))
                self.assertEqual(row["first_ms"], [round(1 + (width - 1) / 1000, 5)] * 4)
                self.assertEqual(row["first_precommit_ms"],
                                 [round(0.5 + (width - 1) / 1000, 5)] * 4)
                self.assertEqual([entry[4] for entry in raw[:width]],
                                 [500_000 + i * 1000 for i in reversed(range(width))])

    def test_rejects_oversize_rows_bad_order_and_impossible_times(self):
        with self.assertRaises(AssertionError):
            replay(2000)
        with self.assertRaises(AssertionError):
            replay(4, duplicate=True)
        with self.assertRaises(AssertionError):
            replay(4, lag=-200_000)


if __name__ == "__main__":
    unittest.main()
