"""Split provider emission to HTTP receipt at the journal and upload boundaries."""
from collections import defaultdict
import json
import math
from pathlib import Path


class Sample:
    def __init__(self):
        self.arrivals = defaultdict(list)
        self.uploads = 0

    def accept(self, job, body, received):
        self.uploads += 1
        for event in body["events"]:
            if event["kind"] != "delta":
                continue
            text = event["payload"]["text"]
            # The managed driver joins already buffered frames, including on
            # first output. Its boundary is measured in bytes, not markers.
            assert len(text.encode()) <= 16 * 1024
            words = text.split("|")
            assert words.pop() == "" and words
            self.arrivals[job].append((event["seq"], received, words))

    def finish(self, trace, row):
        stamps = {}
        trace.seek(0)
        for line in trace:
            if line.startswith(b"PACE "):
                index, sent, ages = json.loads(line[5:])
                for seq, age in ages:
                    key = (f"job{index}", seq)
                    assert key not in stamps
                    stamps[key] = (sent, age)
        samples = defaultdict(list)
        raw = []
        assert len(self.arrivals) == row["turns"]
        for job, groups in self.arrivals.items():
            i = 0
            for seq, received, words in groups:
                posted, age = stamps.pop((job, seq))
                samples["row_width"].append(len(words))
                if i == 0:
                    samples["first_row_width"].append(len(words))
                for word in words:
                    index, late, emitted = map(int, word.split(":"))
                    assert index == i
                    elapsed = received - emitted
                    before = posted - age - emitted
                    network = received - posted
                    assert min(elapsed, age, network) >= 0 and before >= -100_000
                    samples["late_ms"].append(late / 1e6)
                    samples["precommit_ms"].append(before / 1e6)
                    samples["queue_ms"].append(age / 1e6)
                    samples["send_ms"].append(network / 1e6)
                    samples["total_ms"].append(elapsed / 1e6)
                    if i == 0:
                        samples["first_ms"].append(elapsed / 1e6)
                        samples["first_precommit_ms"].append(before / 1e6)
                    raw.append((int(job[3:]), i, seq, late, before, age, network))
                    i += 1
            assert i == 2000
        assert not stamps
        row.update(fragments=len(raw), delta_rows=len(samples["row_width"]), uploads=self.uploads)
        for name, values in samples.items():
            values.sort()
            row[name] = [round(values[math.ceil(len(values) * q) - 1], 5)
                         for q in (0.5, 0.95, 0.99, 1)]
        Path("samples").mkdir(exist_ok=True)
        path = Path("samples", f"pi-{row['round']}-{row['turns']}.json")
        path.write_text(json.dumps({"columns": ["job", "index", "seq", "late_ns",
                                                "precommit_ns", "queue_ns", "send_ns"],
                                    "samples": raw}, separators=(",", ":")))
