"""One local edge on stdin, beat positions and a coarse bass envelope on stdout."""
import json
import sys
import librosa
import numpy as np
from scipy import signal


def analyze(samples, rate):
    if len(samples) < rate * 6 or not np.isfinite(samples).all():
        return None
    sr, hop = 11025, 110
    y = signal.resample_poly(samples, sr, rate)
    if np.max(np.abs(y)) < 0.001:
        return None
    freq, _, spec = signal.stft(y, sr, nperseg=1024, noverlap=1024-hop)
    mag = np.abs(spec)
    bass = np.linalg.norm(mag[freq < 165], axis=0)
    power = np.linalg.norm(mag, axis=0)
    flux = np.maximum(0, np.diff(np.log1p(150 * mag), prepend=0, axis=1))
    onset = flux.mean(axis=0) + 0.35 * flux[freq < 165].mean(axis=0)
    _, ticks = librosa.beat.beat_track(onset_envelope=onset, sr=sr, hop_length=hop,
                                       tightness=120, trim=True)
    if len(ticks) < 9:
        return None
    # Fit a clock to the actual attacks. Reject drifting or weakly supported grids.
    index = np.arange(len(ticks))
    period, phase = np.polyfit(index, ticks, 1)
    times = phase + period * index
    if not 25 < period < 110 or np.percentile(abs(times - ticks), 90) > 4.5:
        return None
    hits = np.array([onset[max(0,t-3):t+4].max() for t in ticks])
    if np.median(hits) < 1.4 * onset.mean():
        return None
    low = np.array([bass[t:t+12].max() for t in ticks])
    accents = low / (low.mean()+1e-6) + hits / (hits.mean()+1e-6)
    def score(meter):
        levels = np.array([accents[j::meter].mean() for j in range(meter)])
        return levels.max() - levels.mean(), levels.argmax()
    four, down = score(4)
    three, alt = score(3)
    meter = 4
    if len(ticks) >= 15 and three > four * 1.4 + 0.18:
        meter, down = 3, alt
    ms = hop * 1000 / sr
    # Extend through at most one quiet bar, never across a long free-time intro.
    beats = []
    for i in range(-meter, len(ticks)+meter):
        # Spectral flux peaks roughly one quarter-window before the attack.
        t = round((phase + i*period)*ms + 256000/sr)
        if 0 <= t <= len(samples)*1000/rate:
            beats.append([t, bool((i-down) % meter == 0)])
    # 100 ms bins, normalized per edge so quiet masters retain their dynamics.
    def envelope(x):
        values = np.maximum.reduceat(x, np.arange(0, len(x), 10))
        return np.clip(values * 200 / (np.percentile(values, 95)+1e-6), 0, 255).astype(int)
    return beats, np.stack([envelope(bass), envelope(power)], axis=1).tolist()


if __name__ == "__main__":
    pcm = np.frombuffer(sys.stdin.buffer.read(), dtype="<f4")
    print(json.dumps(analyze(pcm, int(sys.argv[1])), separators=(",", ":")))
