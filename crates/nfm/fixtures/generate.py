"""Regenerate the short, synthetic ci8 recording next to this file (stdlib only)."""
import json
import math
from pathlib import Path

directory = Path(__file__).parent
sample_rate = 192_000
center_hz = 433_500_000
segment_frames = 9_600
segments = [("strong", 0.56), ("weak-1", 0.06), ("weak-2", 0.06)]
data = bytearray()
for _, amplitude in segments:
    for frame in range(segment_frames):
        t = frame / sample_rate
        # The derivative of the carrier phase contains a 1 kHz tone with 2.5 kHz deviation.
        station = math.tau * 12_500 * t + 2.5 * math.sin(math.tau * 1_000 * t)
        neighbor = math.tau * 60_500 * t
        for component in (math.cos, math.sin):
            sample = amplitude * component(station) + 0.24 * component(neighbor)
            data.append(round(128 * sample) & 255)

metadata = {
    "global": {
        "core:version": "1.2.6",
        "core:datatype": "ci8",
        "core:sample_rate": sample_rate,
        "core:description": "Synthetic 1 kHz NFM tone at +12.5 kHz and an unmodulated carrier at +60.5 kHz.",
    },
    "captures": [{"core:sample_start": 0, "core:frequency": center_hz}],
    "annotations": [
        {"core:sample_start": i * segment_frames, "core:sample_count": segment_frames, "core:label": label}
        for i, (label, _) in enumerate(segments)
    ],
}
(directory / "tone.sigmf-data").write_bytes(data)
(directory / "tone.sigmf-meta").write_text(json.dumps(metadata, indent=2) + "\n")
